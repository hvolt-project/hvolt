//! Decide whether `sign --debug` / `--release` can reuse materials already on disk.
//!
//! Re-provisioning is a network round trip, a fresh keystore and — before this module — an
//! automatic deletion of old AGC certificates. A project whose `signing/<kind>/<kind>.{p12,cer,p7b}`
//! files exist, are consistent with `[app.signing.default]` and were written in one run must be
//! reused silently, without touching the AGC account.
//!
//! The decision is pure local I/O: it never contacts AGC and never deletes anything. Provisioning
//! (and any certificate cleanup) stays a user action; when AGC reports a certificate limit or an
//! expired certificate, [`explain_cert_error`] appends the explicit `hvolt agc certs delete`
//! command instead of deleting anything.

use std::path::{Path, PathBuf};

use crate::support::config::SigningConfig;

/// What `sign` should do with the materials for one package kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaterialsDecision {
    /// The three files exist, `[app.signing.default]` points at them, and they look like one run.
    Reuse,
    /// One or more materials are missing/mismatched; provision new ones (network path).
    Provision(String),
}

/// Decide for `signing/<stem>/` (stem `debug` or `release`).
///
/// Checks, in order:
/// 1. `[app.signing.default]` exists and every required field is filled (plain, not DevEco-encoded);
/// 2. its `store_file`/`certpath`/`profile` resolve to `signing/<stem>/<stem>.{p12,cer,p7b}`;
/// 3. all three files exist and are non-empty;
/// 4. the keystore is not newer than the certificate/profile (an interrupted run leaves a fresh
///    key beside a stale certificate).
///
/// The certificate's own validity is not decoded here: `sign_app` verifies it before signing and
/// reports "Certificate is expired" with its path, and AGC rejects expired CSRs with its own
/// message (see [`explain_cert_error`]).
pub fn materials_decision(project_dir: &Path, stem: &str) -> MaterialsDecision {
    let root_toml = project_dir.join("hvolt.toml");
    let config = match crate::support::config::AppConfig::from_file(&root_toml) {
        Ok(config) => config,
        Err(e) => {
            return MaterialsDecision::Provision(format!("read {}: {e}", root_toml.display()))
        }
    };
    let Some(signing) = config.app.signing.get("default") else {
        return MaterialsDecision::Provision("no [app.signing.default] entry".to_string());
    };
    if let Some(problem) = incomplete_fields(signing) {
        return MaterialsDecision::Provision(problem);
    }

    let dir = project_dir.join("signing").join(stem);
    let expected = [
        ("store_file", dir.join(format!("{stem}.p12"))),
        ("certpath", dir.join(format!("{stem}.cer"))),
        ("profile", dir.join(format!("{stem}.p7b"))),
    ];
    for (field, path) in &expected {
        if !same_path(project_dir, signing_field(signing, field), path) {
            return MaterialsDecision::Provision(format!(
                "[app.signing.default].{field} does not point at {}",
                path.display()
            ));
        }
    }
    for (_, path) in &expected {
        match std::fs::metadata(path) {
            Ok(meta) if meta.len() > 0 => {}
            Ok(_) => return MaterialsDecision::Provision(format!("{} is empty", path.display())),
            Err(e) => {
                return MaterialsDecision::Provision(format!("{}: {e}", path.display()));
            }
        }
    }

    // `prepare_signing` rewrites the .p12 before the AGC calls, so a keystore newer than the
    // certificate/profile it was provisioned with means an interrupted run, not a usable set.
    let modified = |name: &str| -> Option<std::time::SystemTime> {
        std::fs::metadata(dir.join(format!("{stem}.{name}")))
            .and_then(|m| m.modified())
            .ok()
    };
    let (Some(p12), Some(cer), Some(p7b)) = (modified("p12"), modified("cer"), modified("p7b"))
    else {
        return MaterialsDecision::Provision("file timestamps are unavailable".to_string());
    };
    if p12 > cer || p12 > p7b {
        return MaterialsDecision::Provision(
            "keystore is newer than the certificate/profile (interrupted provisioning)".to_string(),
        );
    }
    MaterialsDecision::Reuse
}

/// Wrap an AGC certificate error with explicit user guidance when it is a limit/expiry failure.
///
/// hvolt must never delete certificates by itself: the only remedy offered is the command the
/// user runs deliberately.
/// The only certificate-cleanup remedy hvolt offers: the user runs the command deliberately.
pub fn certificate_cleanup_hint() -> &'static str {
    "hvolt never deletes certificates automatically. Remove one yourself with \
     `hvolt agc certs delete <id> --yes` (see `hvolt agc certs`), then retry `hvolt sign --debug`."
}

pub fn explain_cert_error(message: &str) -> String {
    let lowered = message.to_ascii_lowercase();
    let limit_or_expiry = [
        "limit", "exceed", "maximum", "max cert", "too many", "数量", "超过", "过期", "expire",
    ]
    .iter()
    .any(|needle| lowered.contains(needle));
    if !limit_or_expiry {
        return message.to_string();
    }
    format!(
        "{message}\n  certificate limit/expiry: {}",
        certificate_cleanup_hint()
    )
}

fn signing_field<'a>(signing: &'a SigningConfig, field: &str) -> &'a str {
    match field {
        "store_file" => &signing.store_file,
        "certpath" => &signing.certpath,
        "profile" => &signing.profile,
        _ => "",
    }
}

fn incomplete_fields(signing: &SigningConfig) -> Option<String> {
    for (name, value) in [
        ("store_file", &signing.store_file),
        ("key_alias", &signing.key_alias),
        ("certpath", &signing.certpath),
        ("profile", &signing.profile),
    ] {
        if value.trim().is_empty() {
            return Some(format!("[app.signing.default].{name} is empty"));
        }
    }
    if signing.store_password.is_empty()
        || SigningConfig::password_looks_encoded(&signing.store_password)
    {
        return Some("[app.signing.default].store_password is empty or encoded".to_string());
    }
    if signing.key_password.is_empty() {
        return Some("[app.signing.default].key_password is empty".to_string());
    }
    None
}

/// Resolve a declared path against the project and compare it with the expected one.
fn same_path(project_dir: &Path, declared: &str, expected: &Path) -> bool {
    let declared = PathBuf::from(declared);
    let declared = if declared.is_absolute() {
        declared
    } else {
        project_dir.join(declared)
    };
    match (
        std::fs::canonicalize(&declared),
        std::fs::canonicalize(expected),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => declared == expected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "hvolt-signing-materials-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch");
        root
    }

    fn project(root: &Path, signing_block: &str) {
        let toml = format!(
            r#"[app]
bundle = "com.example.demo"
name = "demo"
version = "1.0.0"
vendor = "example"
icon = "$media:layered_image"
sdk_version = "26.0.0"
compile_sdk_version = "26.0.0"
compatible_sdk_version = "5.0.5(17)"
target_sdk_version = "6.0.0(20)"
bundle_type = "app"
products = ["default"]
runtime_os = "HarmonyOS"
members = ["src"]

{signing_block}

[[app.hnp]]
name = "hnpsample"
version = "1.1"
type = "private"
source = "hnp/hnpsample"
modules = ["entry"]
"#
        );
        std::fs::write(root.join("hvolt.toml"), toml).expect("write config");
    }

    fn complete_materials(root: &Path) {
        let dir = root.join("signing/debug");
        std::fs::create_dir_all(&dir).expect("mkdir");
        // p12 first, then cer/p7b: one provisioning run writes the key before the AGC products.
        std::fs::write(dir.join("debug.p12"), b"p12").expect("p12");
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.join("debug.cer"), b"cer").expect("cer");
        std::fs::write(dir.join("debug.p7b"), b"p7b").expect("p7b");
    }

    const SIGNING: &str = r#"[app.signing.default]
store_file = "signing/debug/debug.p12"
store_password = "plain-password"
key_alias = "debugKey"
key_password = "plain-password"
certpath = "signing/debug/debug.cer"
profile = "signing/debug/debug.p7b"
sign_alg = "SHA256withECDSA"
"#;

    #[test]
    fn complete_materials_are_reused() {
        let root = scratch("reuse");
        complete_materials(&root);
        project(&root, SIGNING);
        assert_eq!(materials_decision(&root, "debug"), MaterialsDecision::Reuse);
    }

    #[test]
    fn a_missing_material_provisions_and_names_it() {
        let root = scratch("missing");
        complete_materials(&root);
        std::fs::remove_file(root.join("signing/debug/debug.p7b")).expect("remove p7b");
        project(&root, SIGNING);
        let decision = materials_decision(&root, "debug");
        match decision {
            MaterialsDecision::Provision(reason) => {
                assert!(reason.contains("debug.p7b"), "{reason}")
            }
            MaterialsDecision::Reuse => panic!("missing p7b must not be reused"),
        }
    }

    #[test]
    fn mismatched_config_path_provisions() {
        let root = scratch("mismatch");
        complete_materials(&root);
        project(
            &root,
            &SIGNING.replace(
                "profile = \"signing/debug/debug.p7b\"",
                "profile = \"signing/other/debug.p7b\"",
            ),
        );
        match materials_decision(&root, "debug") {
            MaterialsDecision::Provision(reason) => assert!(reason.contains("profile"), "{reason}"),
            MaterialsDecision::Reuse => {
                panic!("a profile outside signing/debug must not be reused")
            }
        }
    }

    /// No certificate is ever deleted by the decision or by the error path: the only remedy is
    /// the explicit user command.
    #[test]
    fn never_plans_a_certificate_delete() {
        let root = scratch("no-delete");
        complete_materials(&root);
        project(&root, SIGNING);
        let decision = materials_decision(&root, "debug");
        match decision {
            MaterialsDecision::Reuse | MaterialsDecision::Provision(_) => {}
        }
        for message in [
            "certificate number exceeds the limit",
            "cert add failed: maximum certificate count reached",
            "certificate expired",
            "证书数量超过限制",
        ] {
            let explained = explain_cert_error(message);
            assert!(
                explained.contains("hvolt agc certs delete <id> --yes"),
                "{explained}"
            );
        }
        assert_eq!(
            explain_cert_error("network unreachable"),
            "network unreachable"
        );
    }
}
