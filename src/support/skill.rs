// skill: embedded agent documentation (`hvolt skill list` / `hvolt skill show`) and the
// machine payloads for the discovery surface (`skill list/show/schema/capabilities/check`).

use serde_json::{json, Value};

use crate::support::registry;
use crate::support::registry_schema;

/// Docs embedded into the binary at build time, published for the community audience.
///
/// Sources live in `docs/published/` — sanitised copies of the repo's internal agent
/// notes (no private host names, IPs, user names or device identifiers). They ship with
/// the binary so the same version of the tool always carries the matching documentation.
const HVOLT_SKILL: &str = include_str!("../../docs/published/hvolt-skill.md");
const CLEAN_CODE: &str = include_str!("../../docs/published/clean-code.md");
const HARMONY_DEVICE_FLOW: &str = include_str!("../../docs/published/harmony-device-flow.md");

/// Skill id → embedded document.
pub fn find(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        "hvolt-skill" => Some(("hvolt-skill", HVOLT_SKILL)),
        "clean-code" => Some(("clean-code", CLEAN_CODE)),
        "harmony-device-flow" => Some(("harmony-device-flow", HARMONY_DEVICE_FLOW)),
        _ => None,
    }
}

/// All embedded skill ids, in display order (also the order used by the available hint).
pub fn all() -> &'static [(&'static str, &'static str)] {
    &[
        (
            "hvolt-skill",
            "hvolt 用法、架构与开发指南（社区发布版）[中文]",
        ),
        (
            "clean-code",
            "代码规范与验收闸（fmt/clippy/test 三道）[中文]",
        ),
        (
            "harmony-device-flow",
            "跨主机构建/签名/安装指南（含签名链与实测坑）[English]",
        ),
    ]
}

/// Embedded skill ids, in display order (for the unknown-id hint).
pub fn ids() -> Vec<String> {
    all().iter().map(|(id, _)| id.to_string()).collect()
}

/// Content hash of every embedded document. Two binaries with the same hvolt version
/// can still carry different docs; the hash tells them apart (the version stamp cannot).
pub fn docs_hash() -> String {
    hash_docs(all())
}

/// Hash of a (id, doc) slice — pure, so tests can verify sensitivity to content.
fn hash_docs(docs: &[(&str, &str)]) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for (id, doc) in docs {
        id.hash(&mut h);
        doc.hash(&mut h);
    }
    format!("{:016x}", h.finish())
}

/// Human-friendly listing (header + aligned description column).
pub fn print_list(verbose: bool) {
    // The content hash is a build fingerprint; it means nothing to a reader and reads as
    // noise at the top of a list, so it only shows up when asked for.
    if verbose {
        println!(
            "hvolt {} — embedded docs (content {})",
            env!("CARGO_PKG_VERSION"),
            docs_hash()
        );
    } else {
        println!("hvolt {} — embedded docs", env!("CARGO_PKG_VERSION"));
    }
    println!("{:<20} description", "id");
    for (id, desc) in all() {
        println!("{:<20} {}", id, desc);
    }
}

/// Machine-readable listing: one id per line, nothing else. Agents can consume this
/// without filtering the header rows.
pub fn print_list_plain() {
    for (id, _) in all() {
        println!("{}", id);
    }
}

/// Machine-readable listing: the list payload, rendered. One definition serves the payload and
/// the output, so the JSON an agent reads is the JSON the tests validate.
pub fn print_list_json() {
    let payload = list_payload();
    println!(
        "{}",
        serde_json::to_string_pretty(&payload).expect("list payload serialises")
    );
}

/// Print one embedded skill. Returns `false` when the id is unknown.
pub fn print_skill(name: &str) -> bool {
    match find(name) {
        Some((_, doc)) => {
            println!("{}", doc);
            true
        }
        None => false,
    }
}

// ─── Machine payloads ───
// One function per discovery command, each the contract data the CLI hands over. They carry
// `registry_hash` so a consumer that cached last run's answers can tell the contract moved
// without reading a changelog.

/// The `skill.list` payload: the embedded docs plus the registry fingerprints.
pub fn list_payload() -> Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "content_hash": docs_hash(),
        "registry_hash": registry::registry_hash(),
        "skills": all()
            .iter()
            .map(|(id, description)| json!({"id": id, "description": description}))
            .collect::<Vec<Value>>(),
    })
}

/// The `skill.show` payload for one embedded doc; `None` for an unknown id.
pub fn show_payload(id: &str) -> Option<Value> {
    find(id).map(|(found, doc)| {
        let description = all()
            .iter()
            .find(|(listed, _)| *listed == found)
            .map(|(_, description)| *description)
            .unwrap_or(found);
        json!({
            "id": found,
            "description": description,
            "content": doc,
        })
    })
}

/// The `skill.schema` payload: rendered schemas for every command, or only the scoped one.
/// `None` for a scope that names no command.
pub fn schema_payload(scope: Option<&str>) -> Option<Value> {
    let rows: Vec<Value> = match scope {
        None => registry::COMMANDS
            .iter()
            .filter_map(|row| registry_schema::for_command(row.path))
            .collect(),
        Some(path) => {
            let row = registry::spec(path)?;
            vec![registry_schema::for_command(row.path).expect("registered row has a face")]
        }
    };
    Some(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "registry_hash": registry::registry_hash(),
        "scope": scope,
        "commands": rows,
    }))
}

/// The `skill.capabilities` payload: the support verdict for every capability row and every
/// command, so a consumer can tell "named" from "implemented" from "tested".
pub fn capabilities_payload() -> Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "registry_hash": registry::registry_hash(),
        "capabilities": registry::CAPABILITIES
            .iter()
            .map(|row| {
                json!({
                    "id": row.id,
                    "title": row.title,
                    "support": row.support.as_str(),
                    "blocked_reason": row.blocked_reason,
                    "commands": registry::capability_commands(row.id),
                })
            })
            .collect::<Vec<Value>>(),
        "commands": registry::COMMANDS
            .iter()
            .map(|row| {
                json!({
                    "path": row.path,
                    "support": row.support.as_str(),
                    "blocked_reason": row.blocked_reason,
                    "capabilities": row.capabilities,
                })
            })
            .collect::<Vec<Value>>(),
    })
}

/// The `skill.check` payload: the registry's own consistency verdict.
pub fn check_payload() -> Value {
    let (ok, errors) = match registry::check() {
        Ok(()) => (true, Vec::new()),
        Err(errors) => (false, errors),
    };
    json!({
        "ok": ok,
        "registry_hash": registry::registry_hash(),
        "commands": registry::COMMANDS.len(),
        "capabilities": registry::CAPABILITIES.len(),
        "errors": errors,
    })
}

#[cfg(test)]
mod embedded_docs_tests {
    use super::{all, docs_hash, find, hash_docs, ids};

    /// Every registered skill must be resolvable by its own id (the list and the show
    /// command can never drift apart).
    #[test]
    fn every_listed_skill_is_resolvable() {
        for (id, _) in all() {
            assert!(find(id).is_some(), "listed skill {} not findable", id);
        }
    }

    /// The embedded docs are the community-published set: no private host names, user
    /// names, IP addresses, device identifiers or internal paths. A leak here ships in
    /// every binary and release.
    #[test]
    fn embedded_docs_contain_no_private_identifiers() {
        let private_patterns = [
            "hongyuncong",
            "xyzsu",
            "192.168.",
            "100.64.",
            "PLR-AL00",
            "DevEcoStudioProjects",
            "/Users/",
            "/home/",
            "tailnet",
            "better-harmony-app-build",
        ];
        for (id, doc) in all() {
            for pat in private_patterns {
                assert!(
                    !doc.contains(pat),
                    "skill {} leaks private pattern {:?}",
                    id,
                    pat
                );
            }
        }
    }

    /// The community set is exactly the three published docs; internal agent conventions
    /// (issue tracker, triage labels, domain layout) are not user-facing knowledge.
    #[test]
    fn community_set_is_exactly_three_docs() {
        let ids: Vec<&str> = all().iter().map(|(id, _)| *id).collect();
        assert_eq!(
            ids,
            vec!["hvolt-skill", "clean-code", "harmony-device-flow"]
        );
    }

    /// Unknown ids resolve to nothing (the CLI then exits non-zero).
    #[test]
    fn unknown_skill_is_not_found() {
        assert!(find("domain").is_none());
        assert!(find("issue-tracker").is_none());
        assert!(find("triage-labels").is_none());
    }

    /// The content hash is stable within a build and distinguishes the same version with
    /// different documents (the version stamp alone cannot).
    #[test]
    fn content_hash_is_stable_and_distinct() {
        let h1 = docs_hash();
        let h2 = docs_hash();
        assert_eq!(h1, h2, "same content must hash identically");
        assert_eq!(h1.len(), 16, "expected 16 hex chars, got {}", h1);
        assert!(h1.chars().all(|c| c.is_ascii_hexdigit()), "{}", h1);

        // Different content (same doc set, changed text) must produce a different hash.
        let docs: Vec<(&str, &str)> = all().iter().map(|(id, d)| (*id, *d)).collect();
        let mut changed = docs.clone();
        let extra = format!("{}extra", changed[0].1);
        changed[0].1 = &extra;
        assert_ne!(hash_docs(&docs), hash_docs(&changed));
    }

    /// The available-hint order follows the display order (list and hint never disagree
    /// about the canonical ordering).
    #[test]
    fn ids_match_display_order() {
        let want: Vec<String> = all().iter().map(|(id, _)| id.to_string()).collect();
        assert_eq!(ids(), want);
    }
}

#[cfg(test)]
mod payload_tests {
    use super::{capabilities_payload, check_payload, list_payload, schema_payload, show_payload};
    use crate::support::registry::{self, Support};
    use crate::support::registry_schema::{self};
    use crate::support::shapes;
    use serde_json::Value;

    use crate::device::file::TransferReport;
    use crate::device::shell::{ShellEnd, ShellRun};

    /// A digest-shaped placeholder; the schemas only check the field's form.
    const DIGEST: &str = "9f2c6a19b3e4d7c08152a6b4c3d0e1f2a3b4c5d6e7f809a1b2c3d4e5f6a7b8c9";

    fn schema_of(id: &str) -> Value {
        registry_schema::all()
            .into_iter()
            .find(|(registered, _)| *registered == id)
            .map(|(_, schema)| schema)
            .unwrap_or_else(|| panic!("{id} is registered"))
    }

    /// Every implemented payload satisfies the shape its command row declares: the machine
    /// face and the schema face are one contract, not two documents.
    #[test]
    fn every_supported_payload_satisfies_its_shape() {
        for row in registry::COMMANDS {
            let Some(data) = row.data else {
                continue;
            };
            if row.support != Support::Supported {
                continue;
            }
            let shape = shapes::shape(data)
                .unwrap_or_else(|| panic!("{}: shape {data} not registered", row.path));
            let payload = match row.path {
                "skill.list" => list_payload(),
                "skill.show" => show_payload("hvolt-skill").expect("embedded doc"),
                "skill.schema" => schema_payload(Some("skill.list")).expect("registered command"),
                "skill.capabilities" => capabilities_payload(),
                "skill.check" => check_payload(),
                // The device payloads come from the very producers the CLI adapter calls,
                // fed with synthetic runs — a renamed key fails the shape, not a copy.
                "device.shell" => crate::cli::device::shell_data(&ShellRun {
                    end: ShellEnd::Exited(7),
                    output: "ls: /data/local/tmp: No such file or directory\n"
                        .as_bytes()
                        .to_vec(),
                    trailing_after_exit: false,
                }),
                "device.file.push" => crate::cli::device::push_data(
                    "out/x.hap",
                    "/data/local/tmp/x.hap",
                    None,
                    &TransferReport {
                        bytes: 48213,
                        sha256: DIGEST.to_string(),
                        device_message: None,
                    },
                ),
                "pack" => crate::cli::pack::pack_data(&crate::cli::pack::PackOutcome {
                    product: "default".to_string(),
                    package: "entry".to_string(),
                    unsigned: std::path::PathBuf::from("build/entry-unsigned.hap"),
                    signed: Some(std::path::PathBuf::from("output/entry-signed.hap")),
                    bytes: 2698717,
                    sha256: DIGEST.to_string(),
                }),
                "device.file.pull" => crate::cli::device::pull_data(
                    "/data/local/tmp/x.bin",
                    "./x.bin",
                    &TransferReport {
                        bytes: 1024,
                        sha256: DIGEST.to_string(),
                        device_message: None,
                    },
                ),
                // Owned by the log/fault batch: it upgrades those rows and adds the
                // producers; until then its rows are handed off here, not silently skipped.
                "device.log" | "device.fault" => continue,
                other => panic!("{other}: a supported command without a payload builder"),
            };
            registry_schema::validate(&payload, &registry_schema::render(shape))
                .unwrap_or_else(|problems| panic!("{}: {problems:?}", row.path));
        }
    }

    /// A payload with an undeclared key is drift: the rendered schema must reject it.
    #[test]
    fn an_undeclared_key_is_rejected() {
        let schema = schema_of("skill.list.data");
        let mut payload = list_payload();
        payload["surprise"] = serde_json::json!("undeclared");
        let problems =
            registry_schema::validate(&payload, &schema).expect_err("undeclared key must fail");
        assert!(
            problems.iter().any(|problem| problem.contains("surprise")),
            "{problems:?}"
        );
    }

    /// `skill.schema` scopes to one command and refuses a scope that names nothing.
    #[test]
    fn the_schema_payload_scopes_to_one_command() {
        let scoped = schema_payload(Some("skill.list")).expect("registered command");
        let commands = scoped["commands"].as_array().expect("array");
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0]["path"], "skill.list");
        assert_eq!(scoped["scope"], "skill.list");

        assert!(schema_payload(Some("device.forward")).is_none());

        let unscoped = schema_payload(None).expect("the unscoped face exists");
        assert_eq!(
            unscoped["commands"].as_array().expect("array").len(),
            registry::COMMANDS.len()
        );
    }

    /// `skill.capabilities` mirrors the registry: one entry per row, verdicts as strings.
    #[test]
    fn the_capabilities_payload_mirrors_the_registry() {
        let payload = capabilities_payload();
        let capabilities = payload["capabilities"].as_array().expect("array");
        assert_eq!(capabilities.len(), registry::CAPABILITIES.len());
        let commands = payload["commands"].as_array().expect("array");
        assert_eq!(commands.len(), registry::COMMANDS.len());
        let blocked = commands
            .iter()
            .filter(|row| row["support"] == "blocked")
            .count();
        assert_eq!(blocked, 8, "the blocked surface moved");
        // The tree is shared: the gate asserts the rows the registry batches own, not the
        // exhaustive count another batch is free to grow.
        let supported_paths: Vec<&str> = commands
            .iter()
            .filter(|row| row["support"] == "supported")
            .filter_map(|row| row["path"].as_str())
            .collect();
        for path in [
            "skill.list",
            "skill.show",
            "skill.schema",
            "skill.capabilities",
            "skill.check",
            "device.shell",
            "device.file.push",
            "device.file.pull",
            "pack",
        ] {
            assert!(
                supported_paths.contains(&path),
                "{path} left the supported surface: {supported_paths:?}"
            );
        }
    }

    /// `skill.check` reports the registry's verdict, not its own opinion.
    #[test]
    fn the_check_payload_reports_the_registry_verdict() {
        let payload = check_payload();
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["errors"], serde_json::json!([]));
        assert_eq!(payload["commands"], registry::COMMANDS.len());
        assert_eq!(payload["capabilities"], registry::CAPABILITIES.len());
        assert_eq!(payload["registry_hash"], registry::registry_hash());
    }

    /// The list payload satisfies the shape its command row declares: the machine face and
    /// the schema face are one contract, not two documents.
    #[test]
    fn the_list_payload_satisfies_its_shape() {
        registry_schema::validate(&list_payload(), &schema_of("skill.list.data"))
            .expect("payload must satisfy its shape");
    }

    /// A known id shows its document; an unknown id is nothing (the CLI then exits non-zero).
    #[test]
    fn the_show_payload_carries_the_document() {
        let shown = show_payload("hvolt-skill").expect("community doc is embedded");
        assert_eq!(shown["id"], "hvolt-skill");
        assert!(shown["content"].as_str().expect("string").len() > 1_000);
        assert!(show_payload("domain").is_none());
    }

    /// The show payload satisfies its shape too.
    #[test]
    fn the_show_payload_satisfies_its_shape() {
        let shown: Value = show_payload("clean-code").expect("community doc is embedded");
        registry_schema::validate(&shown, &schema_of("skill.show.data"))
            .expect("payload must satisfy its shape");
    }
}
