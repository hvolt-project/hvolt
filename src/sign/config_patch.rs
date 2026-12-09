//! Update only the signing table of `hvolt.toml`, leaving every other table, array of
//! tables, key and value in place.
//!
//! The remote signing flow (AGC `--debug` / `--release`) used to write the file by
//! serializing the typed [`AppConfig`], which silently dropped everything the type does not
//! model — notably the `[[app.hnp]]` declarations and any root table such as `[native]`.
//! Signing is a single-table update, so it is done on the TOML document instead.
//!
//! Comment policy: the file is parsed and re-serialized, so comments and the original
//! layout are not preserved. Every table/array/key is preserved and the command reports
//! which signing entry it updated; user content is never silently dropped.

use std::path::Path;

use crate::support::config::SigningConfig;

/// Write `signing` as `[app.signing.<product>]`, preserving the rest of the document.
///
/// A legacy flat `[app.signing]` table (single signing config on `app.signing` itself) is
/// migrated to `[app.signing.default]` rather than replaced, so an existing config keeps
/// its values. Unknown keys inside the product table are kept; only the seven known
/// signing fields are written.
pub fn write_signing_materials(
    root_toml: &Path,
    product: &str,
    signing: &SigningConfig,
) -> Result<(), String> {
    let text = std::fs::read_to_string(root_toml)
        .map_err(|e| format!("read {}: {e}", root_toml.display()))?;
    let mut document: toml::Value =
        toml::from_str(&text).map_err(|e| format!("parse {}: {e}", root_toml.display()))?;
    let app = document
        .get_mut("app")
        .and_then(toml::Value::as_table_mut)
        .ok_or_else(|| format!("{}: no [app] table", root_toml.display()))?;

    let signing_table = app
        .entry("signing")
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()))
        .as_table_mut()
        .ok_or_else(|| format!("{}: [app.signing] is not a table", root_toml.display()))?;

    // Legacy shape: the seven signing keys sit directly on `[app.signing]`.
    let legacy = [
        "store_file",
        "store_password",
        "key_alias",
        "key_password",
        "certpath",
        "profile",
        "sign_alg",
    ]
    .iter()
    .any(|key| signing_table.contains_key(*key));
    if legacy {
        let flat = std::mem::take(signing_table);
        let mut products = toml::map::Map::new();
        products.insert("default".to_string(), toml::Value::Table(flat));
        *signing_table = products;
    }

    let product_table = signing_table
        .entry(product.to_string())
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()))
        .as_table_mut()
        .ok_or_else(|| {
            format!(
                "{}: [app.signing.{product}] is not a table",
                root_toml.display()
            )
        })?;
    let fields = [
        ("store_file", signing.store_file.as_str()),
        ("store_password", signing.store_password.as_str()),
        ("key_alias", signing.key_alias.as_str()),
        ("key_password", signing.key_password.as_str()),
        ("certpath", signing.certpath.as_str()),
        ("profile", signing.profile.as_str()),
        ("sign_alg", signing.sign_alg.as_str()),
    ];
    for (key, value) in fields {
        product_table.insert(key.to_string(), toml::Value::String(value.to_string()));
    }

    let rendered = toml::to_string_pretty(&document)
        .map_err(|e| format!("serialize {}: {e}", root_toml.display()))?;
    std::fs::write(root_toml, rendered)
        .map_err(|e| format!("write {}: {e}", root_toml.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::config::AppConfig;

    fn scratch(name: &str) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("hvolt-sign-config-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch");
        root.join("hvolt.toml")
    }

    fn signing() -> SigningConfig {
        SigningConfig {
            store_file: "signing/debug/debug.p12".to_string(),
            store_password: "secret".to_string(),
            key_alias: "debugKey".to_string(),
            key_password: "secret".to_string(),
            certpath: "signing/debug/debug.cer".to_string(),
            profile: "signing/debug/debug.p7b".to_string(),
            sign_alg: "SHA256withECDSA".to_string(),
        }
    }

    const RICH: &str = r#"[app]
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

[app.signing]

[[app.hnp]]
name = "hnpsample"
version = "1.1"
type = "private"
source = "hnp/hnpsample"
modules = ["entry"]

[native]
note = "root table"

[products]

[dependencies]

[registries]
"#;

    /// The update touches only `[app.signing.default]`: the HNP declaration, the root
    /// `[native]` table and every other table survive, and `hnp_pack` still parses the file.
    #[test]
    fn preserves_every_other_table_and_the_hnp_declaration() {
        let path = scratch("rich");
        std::fs::write(&path, RICH).expect("write fixture");
        write_signing_materials(&path, "default", &signing()).expect("write signing");

        let text = std::fs::read_to_string(&path).expect("read back");
        let document: toml::Value = toml::from_str(&text).expect("valid toml");
        assert!(document.get("app").and_then(|app| app.get("hnp")).is_some());
        assert!(document.get("native").is_some());
        assert!(document.get("products").is_some());
        assert!(document.get("dependencies").is_some());
        assert_eq!(
            document
                .get("app")
                .and_then(|app| app.get("signing"))
                .and_then(|signing| signing.get("default"))
                .and_then(|default| default.get("store_file"))
                .and_then(toml::Value::as_str),
            Some("signing/debug/debug.p12")
        );

        let declarations = crate::build::artifacts::hnp_pack::declarations(&path)
            .expect("hnp declarations still parse");
        assert_eq!(declarations.len(), 1);
        assert_eq!(declarations[0].name, "hnpsample");
        assert_eq!(declarations[0].modules, vec!["entry".to_string()]);

        let parsed = AppConfig::from_file(&path).expect("typed config still loads");
        assert_eq!(parsed.app.bundle, "com.example.demo");
    }

    /// A legacy flat `[app.signing]` is migrated into `default`, not discarded.
    #[test]
    fn migrates_a_legacy_single_signing_table() {
        let path = scratch("legacy");
        std::fs::write(
            &path,
            RICH.replace(
                "[app.signing]",
                r#"[app.signing]
store_file = "old.p12"
store_password = "old"
key_alias = "old"
key_password = "old"
certpath = "old.cer"
profile = "old.p7b"
sign_alg = "SHA256withECDSA""#,
            ),
        )
        .expect("write fixture");
        write_signing_materials(&path, "default", &signing()).expect("write signing");

        let document: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).expect("toml");
        let default = document
            .get("app")
            .and_then(|app| app.get("signing"))
            .and_then(|signing| signing.get("default"))
            .and_then(toml::Value::as_table)
            .expect("[app.signing.default]");
        assert_eq!(
            default["store_file"].as_str(),
            Some("signing/debug/debug.p12")
        );
        assert!(document.get("app").and_then(|app| app.get("hnp")).is_some());
    }

    /// Unknown keys in the product table are carried through; only known fields change.
    #[test]
    fn keeps_unknown_keys_inside_the_product_table() {
        let path = scratch("unknown");
        std::fs::write(
            &path,
            RICH.replace(
                "[app.signing]",
                "[app.signing]\n\n[app.signing.default]\ncustom_note = \"keep me\"\n",
            ),
        )
        .expect("write fixture");
        write_signing_materials(&path, "default", &signing()).expect("write signing");

        let document: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).expect("toml");
        let default = document
            .get("app")
            .and_then(|app| app.get("signing"))
            .and_then(|signing| signing.get("default"))
            .and_then(toml::Value::as_table)
            .expect("default");
        assert_eq!(default["custom_note"].as_str(), Some("keep me"));
        assert_eq!(default["profile"].as_str(), Some("signing/debug/debug.p7b"));
    }
}
