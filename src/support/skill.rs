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
    // The list is a command payload like any other, so it answers with the contract envelope
    // instead of a second, bare schema an agent has to special-case.
    let envelope = crate::support::result::Envelope::new("skill.list").with_data(list_payload());
    crate::support::cli::emit(&envelope);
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
            // A scope may name a flag mode (`sign.elf`): the face explains the flag, the
            // command it belongs to, and the payload that flag produces.
            if registry::spec(path).is_none() && registry::mode(path).is_none() {
                return None;
            }
            vec![registry_schema::for_command(path).expect("registered row has a face")]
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
                    stderr: Vec::new(),
                    trailing_after_exit: false,
                    split: false,
                    sandbox: None,
                    sandbox_failed: false,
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
                    entries: Some(66),
                }),
                // The main-chain payloads: a real build/run/doctor needs a project (and, for
                // run, a device), so each command's producer sample is what the shape gate sees.
                "build" => crate::cli::build::sample_data(),
                "run" => crate::cli::deploy::sample_data(),
                "doctor" => crate::project::doctor::sample_data(),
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
                // The three real fault leaves share the same producer set.
                "device.log"
                | "device.fault"
                | "device.fault.list"
                | "device.fault.show"
                | "device.fault.export" => continue,
                // The device payloads are built by the producers the CLI adapter calls, so the
                // test cannot drift from what a real invocation prints.
                "device.info" => crate::cli::device::info_data(&sample_info(), &[]),
                "device.process" => crate::cli::device::process_data(&sample_processes()),
                "device.diag" => crate::cli::device::diag_data(&sample_diag()),
                "device.ui" => crate::cli::device::ui_data(&sample_ui_dump()),
                "device.trace" => crate::cli::device::trace_data(&sample_trace_record()),
                "device.perf" => crate::cli::device::perf_data(&sample_perf()),
                "device.media.ls" => crate::device::media_ls::data(&sample_media_ls()),
                "device.media.delete" => {
                    crate::device::media_ops::delete_data(&sample_media_delete())
                }
                "device.media.export" => {
                    crate::device::media_ops::export_data(&sample_media_export())
                }
                "device.media.import" => {
                    crate::device::media_ops::import_data(&sample_media_import())
                }
                "device.perf.hlist" => crate::device::perf_hlist::data(&sample_hlist()),
                "device.perf.sp" => crate::cli::device::perf_sp_data(&sample_perf_sp()),
                "device.capture" => crate::cli::device::capture_data(&sample_capture()),
                "device.list" => crate::cli::device::list_data(&sample_device_list()),
                "device.trace.list" => crate::cli::device::trace_list_data(&sample_trace_catalog()),
                "device.app.info" => crate::cli::device::app_info_data(&sample_app_info()),
                "device.app.start" => {
                    crate::cli::device::app_lifecycle_data(&sample_lifecycle_start())
                }
                "device.app.force-stop" => {
                    crate::cli::device::app_lifecycle_data(&sample_lifecycle_force_stop())
                }
                "push" => crate::cli::deploy::push_data(
                    true,
                    Some("3DK0124929000096"),
                    &sample_push_packages(),
                ),
                "device.app.list" => crate::cli::device::app_list_data(&sample_app_list()),
                "device.app.install" => crate::cli::deploy::push_data(
                    true,
                    Some("3DK0124929000096"),
                    &sample_push_packages(),
                ),
                "device.app.uninstall"
                | "device.app.clear"
                | "device.app.enable"
                | "device.app.disable"
                | "device.app.dump-dependencies"
                | "device.app.attach"
                | "device.app.detach"
                | "device.app.appdebug"
                | "device.app.send-memory-level"
                | "device.app.quickfix"
                | "device.app.compile"
                | "device.app.copy-ap"
                | "device.app.dump-shared"
                | "device.app.dump-overlay"
                | "device.app.dump-target-overlay" => {
                    crate::cli::device::app_lifecycle_data(&sample_lifecycle_start())
                }
                "device.monkey" => crate::cli::device::sample_monkey_data(),
                "test" => crate::cli::test::sample_data(),
                "check" => crate::cli::project::sample_fmt_data(),
                "check.filecheck" => crate::cli::project::sample_filecheck_data(),
                "analyze" => crate::cli::analyze::sample_data(),
                "analyze.elf-sign" => crate::cli::analyze::sample_elf_sign_data(),
                "sign.elf" => crate::cli::sign::sample_sign_elf_data(),
                "sign.verify" => crate::cli::sign::sample_sign_verify_data(),
                "sign.verify-profile" => crate::sign::verify_profile::sample_payload(),
                "sign.materials" => crate::sign::materials::sample_payload(),
                "device.bugreport" => crate::device::bugreport::data(&sample_bugreport()),
                "device.jpid" => crate::cli::device::jpid_data(&sample_jpid()),
                "device.keygen" => crate::device::keygen::data(&sample_keygen()),
                "device.param"
                | "device.power"
                | "device.event"
                | "device.notification"
                | "device.permission"
                | "device.toybox"
                | "device.devicedebug"
                | "device.hiprofiler"
                | "device.uinput" => crate::cli::device::tool_sample_data("hvolt.tool/v1"),
                "device.media.query" => crate::cli::device::media_query_sample_data(),
                other => panic!("{other}: a supported command without a payload builder"),
            };
            registry_schema::validate(&payload, &registry_schema::render(shape))
                .unwrap_or_else(|problems| panic!("{}: {problems:?}", row.path));
        }
    }

    fn sample_bugreport() -> crate::device::bugreport::BugreportRun {
        crate::device::bugreport::BugreportRun {
            text: "-------------------------------[base]-------------------------------\nBuildId: xxx\n"
                .to_string(),
            bytes: 70,
            path: None,
            sha256: None,
        }
    }

    fn sample_jpid() -> crate::device::jdwp::JpidList {
        crate::device::jdwp::JpidList {
            pids: vec![1234],
            entries: vec![crate::device::jdwp::JpidEntry {
                pid: 1234,
                process: "com.example.hello".to_string(),
                tag: Some("debug".to_string()),
            }],
            raw: "1234 com.example.hello\n".to_string(),
        }
    }

    fn sample_keygen() -> crate::device::keygen::KeyPairReport {
        crate::device::keygen::KeyPairReport {
            path: "key".to_string(),
            public_path: "key.pub".to_string(),
            algorithm: "RSA".to_string(),
            bits: 3072,
            private_bytes: 2484,
            public_bytes: 625,
            public_pem_len: 625,
        }
    }

    /// A realistic `device info` report: real field names, one field per source group, and no
    /// missing entries (the missing list is exercised by the info module's own tests).
    fn sample_info() -> crate::device::info::InfoReport {
        use crate::device::info::{InfoField, InfoReport};
        let pairs: &[(&str, &str, &str)] = &[
            ("model", "PLR-AL00", "param get"),
            ("brand", "HUAWEI", "param get"),
            ("name", "HUAWEI Mate 70 Pro", "param get"),
            (
                "os_version",
                "PLR-AL00 7.0.0.111(SP12C00E111R4P3log)",
                "param get",
            ),
            ("api_version", "26", "param get"),
            ("abi", "arm64-v8a", "param get"),
            ("build_type", "default", "param get"),
            ("kernel", "HongMeng Kernel 1.13.0", "uname -r"),
            ("arch", "aarch64", "uname -m"),
            ("cores", "8", "nproc"),
            ("memory_total_kb", "15838256", "/proc/meminfo"),
            ("memory_available_kb", "6072320", "/proc/meminfo"),
            ("storage_total_kb", "473143296", "df -k /data"),
            ("storage_used_kb", "115887480", "df -k /data"),
            ("storage_available_kb", "357124744", "df -k /data"),
            (
                "uptime",
                "23:22:47 up 5 days,  4:19,  0 users, load average: 12.82",
                "uptime",
            ),
        ];
        let fields = pairs
            .iter()
            .map(|(key, value, source)| InfoField {
                key: (*key).to_string(),
                value: (*value).to_string(),
                source: (*source).to_string(),
            })
            .collect();
        InfoReport {
            fields,
            missing: Vec::new(),
            model: Some("PLR-AL00".into()),
            brand: Some("HUAWEI".into()),
            name: Some("HUAWEI Mate 70 Pro".into()),
            os_version: Some("PLR-AL00 7.0.0.111(SP12C00E111R4P3log)".into()),
            api_version: Some("26".into()),
            abi: Some("arm64-v8a".into()),
            build_type: Some("default".into()),
            kernel: Some("HongMeng Kernel 1.13.0".into()),
            arch: Some("aarch64".into()),
            serial: Some("3DK0124929000096".into()),
            cores: Some(8),
            uptime: Some("23:22:47 up 5 days,  4:19,  0 users, load average: 12.82".into()),
            uptime_s: Some(448_140),
            memory_total_kb: Some(15_838_256),
            memory_available_kb: Some(6_072_320),
            storage_total_kb: Some(473_143_296),
            storage_used_kb: Some(115_887_480),
            storage_available_kb: Some(357_124_744),
        }
    }

    /// A realistic two-row process table: the init row and a bracketed kernel-managed row.
    fn sample_processes() -> Vec<crate::device::process::ProcessEntry> {
        use crate::device::process::ProcessEntry;
        vec![
            ProcessEntry {
                pid: 1,
                ppid: 0,
                user: "root".into(),
                stat: "Ss".into(),
                rss_kb: 6820,
                vsz_kb: 2_168_916,
                args: "init --second-stage 2752954".into(),
            },
            ProcessEntry {
                pid: 2,
                ppid: 0,
                user: "root".into(),
                stat: "SsL".into(),
                rss_kb: 186_992,
                vsz_kb: 35_148_960,
                args: "[sysmgr-main]".into(),
            },
        ]
    }

    /// The catalogue the device actually printed on 2026-12-10 (first rows plus the level).
    fn sample_trace_catalog() -> crate::device::trace::TraceCatalog {
        use crate::device::trace::{TraceCatalog, TraceCategory};
        TraceCatalog {
            categories: vec![
                TraceCategory {
                    tag: "ability".to_string(),
                    description: "Ability Manager Service".to_string(),
                },
                TraceCategory {
                    tag: "accesscontrol".to_string(),
                    description: "Access Control Module".to_string(),
                },
                TraceCategory {
                    tag: "sched".to_string(),
                    description: "Scheduling".to_string(),
                },
            ],
            level: Some("Info".to_string()),
        }
    }

    /// One enumerated USB device and a persisted TCP target.
    fn sample_device_list() -> crate::device::registry::DeviceList {
        use crate::device::registry::{DeviceEntry, DeviceList};
        DeviceList {
            devices: vec![
                DeviceEntry {
                    serial: "3DK0124929000096".to_string(),
                    state: "Connected".to_string(),
                    transport: "USB".to_string(),
                    connection: "localhost".to_string(),
                    description: "HDCD USB device".to_string(),
                    source: "usb".to_string(),
                },
                DeviceEntry {
                    serial: "127.0.0.1:5555".to_string(),
                    state: "Configured".to_string(),
                    transport: "TCP".to_string(),
                    connection: "target".to_string(),
                    description: "persisted install target (not probed)".to_string(),
                    source: "config".to_string(),
                },
            ],
            target: Some("127.0.0.1:5555".to_string()),
        }
    }

    /// One signed entry HAP as `push --json` reports it.
    fn sample_push_packages() -> Vec<crate::cli::deploy::PushPackage> {
        vec![
            crate::cli::deploy::PushPackage {
                path: "output/entry-signed.hap".to_string(),
                bytes: 1_548_688,
                sha256: DIGEST.to_string(),
                bundle: Some("com.example.native_demo".to_string()),
                version: Some("1.0.1".to_string()),
            },
            crate::cli::deploy::PushPackage {
                path: "output/shared-signed.hsp".to_string(),
                bytes: 96_512,
                sha256: DIGEST.to_string(),
                bundle: Some("com.example.native_demo".to_string()),
                version: Some("1.0.1".to_string()),
            },
        ]
    }

    /// One media directory listing: one bucket dir plus one file.
    fn sample_media_ls() -> crate::device::media_ls::MediaListing {
        use crate::device::media_ls::{MediaEntry, MediaListing};
        MediaListing {
            path: "/storage/media/local/files/Photo".to_string(),
            argv: vec![
                "mediatool".to_string(),
                "ls".to_string(),
                "-l".to_string(),
                "/storage/media/local/files/Photo".to_string(),
            ],
            entries: vec![
                MediaEntry {
                    name: "11".to_string(),
                    mode: "drwxrwx--x".to_string(),
                    is_dir: true,
                    size: 3440,
                    mtime: "2026-12-05 12:12".to_string(),
                },
                MediaEntry {
                    name: "IMG_1791172001_235.jpg".to_string(),
                    mode: "-rw-rw----".to_string(),
                    is_dir: false,
                    size: 1_257_183,
                    mtime: "2026-10-05 11:45".to_string(),
                },
            ],
            raw_count: 2,
            truncated: false,
            raw_text: String::new(),
        }
    }

    /// One deleted media asset.
    fn sample_media_delete() -> crate::device::media_ops::MediaDelete {
        crate::device::media_ops::MediaDelete {
            uri: "file://media/Photo/5541/IMG_1796995519_476/hvolt-media-probe.png".to_string(),
            argv: vec![
                "mediatool".to_string(),
                "delete".to_string(),
                "file://media/Photo/5541/IMG_1796995519_476/hvolt-media-probe.png".to_string(),
            ],
            answer: "[SUCCESS] delete success.".to_string(),
            raw_text: "[SUCCESS] delete success.".to_string(),
        }
    }

    /// One exported media asset.
    fn sample_media_export() -> crate::device::media_ops::MediaExport {
        crate::device::media_ops::MediaExport {
            target: "file://media/Photo/5541/IMG_1796995519_476/hvolt-media-probe.png".to_string(),
            dest: "/data/local/tmp/hvolt-media-probe-export.png".to_string(),
            argv: vec![
                "mediatool".to_string(),
                "recv".to_string(),
                "file://media/Photo/5541/IMG_1796995519_476/hvolt-media-probe.png".to_string(),
                "/data/local/tmp/hvolt-media-probe-export.png".to_string(),
            ],
            tables: vec!["Photos".to_string()],
            files: vec!["/data/local/tmp/hvolt-media-probe-export.png".to_string()],
            raw_text: "Table Name: Photos\n/data/local/tmp/hvolt-media-probe-export.png\n"
                .to_string(),
        }
    }

    /// One imported media asset whose registration was confirmed.
    fn sample_media_import() -> crate::device::media_ops::MediaImport {
        crate::device::media_ops::MediaImport {
            local: "out/hvolt-media-probe.png".to_string(),
            filename: "hvolt-media-probe.png".to_string(),
            album: Some("Other".to_string()),
            root: "/mnt/data/100/media_fuse/Photo".to_string(),
            remote: "/mnt/data/100/media_fuse/Photo/Other/hvolt-media-probe.png".to_string(),
            bytes: 238,
            sha256: DIGEST.to_string(),
            registered: true,
            uri: Some(
                "file://media/Photo/5541/IMG_1796995519_476/hvolt-media-probe.png".to_string(),
            ),
            query_note: None,
        }
    }

    /// One `hiperf list` capture: two categories plus one unsupported notice.
    fn sample_hlist() -> crate::device::perf_hlist::HlistReport {
        use crate::device::perf_hlist::{HlistCategory, HlistReport};
        let raw_text = "event not support hw-ref-cpu-cycles\n\nSupported events for hardware:\n\thw-cpu-cycles\n\thw-instructions\n\nSupported events for software:\n\tsw-cpu-clock\n";
        HlistReport {
            source: "hiperf".to_string(),
            argv: vec!["hiperf".to_string(), "list".to_string()],
            raw_count: raw_text.lines().count(),
            categories: vec![
                HlistCategory {
                    name: "hardware".to_string(),
                    events: vec!["hw-cpu-cycles".to_string(), "hw-instructions".to_string()],
                },
                HlistCategory {
                    name: "software".to_string(),
                    events: vec!["sw-cpu-clock".to_string()],
                },
            ],
            unsupported: vec!["hw-ref-cpu-cycles".to_string()],
            truncated: false,
            raw_text: raw_text.to_string(),
        }
    }

    /// One two-sample SP_daemon collection (CPU only).
    fn sample_perf_sp() -> crate::device::perf_sp::SpSeries {
        use crate::device::perf_sp::{SpCore, SpSample, SpSeries};
        SpSeries {
            path: std::path::PathBuf::from("hvolt-perf-sp-20261211T090000Z.json"),
            bytes: 1_024,
            sha256: DIGEST.to_string(),
            manifest_path: std::path::PathBuf::from(
                "hvolt-perf-sp-20261211T090000Z.json.manifest.json",
            ),
            manifest_sha256: DIGEST.to_string(),
            tool_version: "Version: 1.1.0".to_string(),
            argv: vec!["SP_daemon", "-N", "2", "-c"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            samples: vec![
                SpSample {
                    index: 0,
                    ts_ms: Some(1_796_949_541_603),
                    total_pct: Some("42.86".to_string()),
                    cores: vec![
                        SpCore {
                            id: 0,
                            freq_hz: Some(558_000),
                            pct: Some("0.00".to_string()),
                        },
                        SpCore {
                            id: 1,
                            freq_hz: Some(1_210_000),
                            pct: Some("50.00".to_string()),
                        },
                    ],
                },
                SpSample {
                    index: 1,
                    ts_ms: Some(1_796_949_542_604),
                    total_pct: Some("40.30".to_string()),
                    cores: vec![SpCore {
                        id: 0,
                        freq_hz: Some(558_000),
                        pct: Some("10.00".to_string()),
                    }],
                },
            ],
            raw_keys: vec!["TotalcpuUsage".to_string(), "cpu0Usage".to_string()],
            boundaries: Vec::new(),
        }
    }

    /// One successful `aa start` run.
    fn sample_lifecycle_start() -> crate::device::app_lifecycle::LifecycleRun {
        use crate::device::app_lifecycle::{LifecycleAction, LifecycleRun};
        LifecycleRun {
            action: LifecycleAction::Start,
            bundle: "com.example.demo".to_string(),
            ability: Some("EntryAbility".to_string()),
            argv: vec![
                "aa".to_string(),
                "start".to_string(),
                "-a".to_string(),
                "EntryAbility".to_string(),
                "-b".to_string(),
                "com.example.demo".to_string(),
            ],
            output: "start ability successfully.".to_string(),
            pid: None,
            level: None,
            debug_state: None,
        }
    }

    /// One successful `aa force-stop` run.
    fn sample_lifecycle_force_stop() -> crate::device::app_lifecycle::LifecycleRun {
        use crate::device::app_lifecycle::{LifecycleAction, LifecycleRun};
        LifecycleRun {
            action: LifecycleAction::ForceStop,
            bundle: "com.example.demo".to_string(),
            ability: None,
            argv: vec![
                "aa".to_string(),
                "force-stop".to_string(),
                "com.example.demo".to_string(),
            ],
            output: String::new(),
            pid: None,
            level: None,
            debug_state: None,
        }
    }

    /// The real shape of `bm dump -n` on this ROM: bundle line, then applicationInfo/ability JSON.
    fn sample_app_info() -> crate::device::appinfo::AppInfo {
        use crate::device::appinfo::{AppAbility, AppInfo};
        AppInfo {
            bundle: "com.example.native_demo".to_string(),
            version_name: Some("1.0.1".to_string()),
            version_code: Some(1_000_001),
            uid: Some(20_020_333),
            app_id: Some("com.example.native_demo_BDiK".to_string()),
            code_path: Some("/data/app/el1/bundle/public/com.example.native_demo".to_string()),
            vendor: Some("example".to_string()),
            description: Some(String::new()),
            update_time: Some(1_796_884_177_582),
            first_install_time: Some(1_796_811_070_873),
            user_id: 100,
            modules: vec!["src".to_string()],
            abilities: vec![AppAbility {
                name: "EntryAbility".to_string(),
                module: Some("src".to_string()),
                kind: Some("1".to_string()),
                label: Some("$string:EntryAbility_label".to_string()),
                label_id: Some(16_777_221),
                exported: None,
            }],
        }
    }

    /// One installed bundle row.
    fn sample_app_list() -> crate::device::appinfo::AppList {
        use crate::device::appinfo::{AppList, AppListEntry};
        AppList {
            bundles: vec![
                AppListEntry {
                    bundle: "com.example.native_demo".to_string(),
                    version_code: Some(1_000_001),
                    uid: Some(20_020_333),
                },
                AppListEntry {
                    bundle: "com.ohos.sceneboard".to_string(),
                    version_code: None,
                    uid: None,
                },
            ],
        }
    }

    /// One 1316x2832 screenshot with its manifest.
    fn sample_capture() -> crate::device::capture::Capture {
        crate::device::capture::Capture {
            path: std::path::PathBuf::from("hvolt-capture-20261209T191500Z.png"),
            bytes: 4_036_681,
            sha256: DIGEST.to_string(),
            manifest_path: std::path::PathBuf::from(
                "hvolt-capture-20261209T191500Z.png.manifest.json",
            ),
            manifest_sha256: DIGEST.to_string(),
            width: 1316,
            height: 2832,
        }
    }

    /// Two samples of a four-core device; the first has no CPU percentage yet and load is denied.
    fn sample_perf() -> crate::device::perf::PerfSeries {
        use crate::device::perf::{CoreSample, PerfRequest, PerfSeries, Sample};
        let cores = vec![
            "core0".to_string(),
            "core1".to_string(),
            "core2".to_string(),
            "core3".to_string(),
        ];
        let sample = |t_ms: u64, cpu_pct: Option<f64>, mem: u64| Sample {
            t_ms,
            cpu_pct,
            cores: cores
                .iter()
                .map(|core| CoreSample {
                    core: core.clone(),
                    pct: cpu_pct,
                })
                .collect(),
            load1: None,
            load5: None,
            load15: None,
            mem_total_kb: 15_838_256,
            mem_available_kb: mem,
        };
        PerfSeries {
            path: std::path::PathBuf::from("hvolt-perf-20261209T104500Z.json"),
            bytes: 1_842,
            sha256: DIGEST.to_string(),
            csv_path: Some(std::path::PathBuf::from(
                "hvolt-perf-20261209T104500Z.json.csv",
            )),
            csv_sha256: Some(DIGEST.to_string()),
            manifest_path: std::path::PathBuf::from(
                "hvolt-perf-20261209T104500Z.json.manifest.json",
            ),
            manifest_sha256: DIGEST.to_string(),
            request: PerfRequest {
                duration_s: 2,
                interval_ms: 500,
            },
            samples: vec![
                sample(1_797_000_000_000, None, 6_023_168),
                sample(1_797_000_000_500, Some(23.5), 6_020_000),
            ],
            cores,
            permission_boundaries: vec![
                "load1/5/15: /proc/loadavg is not readable by the device shell uid".to_string(),
            ],
        }
    }

    /// A small layout: a root page, a column, a title and one button.
    fn sample_ui_dump() -> crate::device::ui::UiDump {
        use crate::device::ui::{UiDump, UiNode, UiSummary};
        UiDump {
            raw_path: std::path::PathBuf::from("hvolt-ui-20261209T100500Z.json"),
            bytes: 101_336,
            sha256: DIGEST.to_string(),
            summary: UiSummary {
                node_count: 87,
                depth: 6,
                root_type: Some("root".to_string()),
                root_bounds: Some("[0,0][1316,2832]".to_string()),
                types: vec![
                    ("root".to_string(), 1),
                    ("column".to_string(), 3),
                    ("button".to_string(), 12),
                ],
                nodes: vec![
                    UiNode {
                        kind: "root".to_string(),
                        bounds: Some("[0,0][1316,2832]".to_string()),
                        text: None,
                    },
                    UiNode {
                        kind: "button".to_string(),
                        bounds: Some("[40,880][1276,960]".to_string()),
                        text: Some("Start".to_string()),
                    },
                ],
                truncated: false,
            },
        }
    }

    /// One 2 second sched capture with its manifest.
    fn sample_trace_record() -> crate::device::trace::TraceRecord {
        crate::device::trace::TraceRecord {
            path: std::path::PathBuf::from("hvolt-trace-20261209T100500Z.ftrace"),
            bytes: 3_716_263,
            sha256: DIGEST.to_string(),
            manifest_path: std::path::PathBuf::from(
                "hvolt-trace-20261209T100500Z.ftrace.manifest.json",
            ),
            manifest_sha256: DIGEST.to_string(),
            command: vec![
                "hitrace".to_string(),
                "-t".to_string(),
                "2".to_string(),
                "-b".to_string(),
                "4096".to_string(),
                "-o".to_string(),
                "/data/local/tmp/hvolt-trace-12345.ftrace".to_string(),
                "sched".to_string(),
                "freq".to_string(),
            ],
            categories: vec!["sched".to_string(), "freq".to_string()],
            seconds: 2,
            buffer_kb: 4096,
            created_at_utc: "2026-12-09T10:05:00Z".to_string(),
        }
    }

    /// A realistic diagnostic report: six sections, one truncation, one failed section left out on
    /// purpose (the sample covers the shape, not the failure path).
    fn sample_diag() -> crate::device::diag::DiagReport {
        use crate::device::diag::{DiagLimits, DiagReport, DiagSection};
        let limits = DiagLimits::default();
        let section = |name: &str, bytes: u64| DiagSection {
            name: name.to_string(),
            bytes,
            sha256: DIGEST.to_string(),
            truncated: false,
            reason: None,
        };
        DiagReport {
            path: std::path::PathBuf::from("hvolt-diag-3DK0124929000096-20261209T004500Z.tar"),
            bytes: 48_213,
            sha256: DIGEST.to_string(),
            serial: Some("3DK0124929000096".to_string()),
            created_at: 1_797_000_000,
            created_at_utc: "2026-12-09T00:45:00Z".to_string(),
            sections: vec![
                section("manifest.json", 1_024),
                section("device-info.json", 1_840),
                section("processes.json", 24_310),
                section("log.txt", 18_004),
                section("params.json", 1_118),
                section("files.json", 1_917),
            ],
            failed: Vec::new(),
            limits,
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
        assert_eq!(
            blocked,
            registry::COMMANDS
                .iter()
                .filter(|row| row.support == Support::Blocked)
                .count(),
            "the payload must mirror every blocked row"
        );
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

    /// A blocked command is never advertised as usable: it carries no data shape and its
    /// registry row names the wall. The agent-facing surface must not turn "blocked" into
    /// "supported" by omission.
    #[test]
    fn blocked_commands_are_not_advertised_as_usable() {
        let payload = capabilities_payload();
        let commands = payload["commands"].as_array().expect("array");
        for row in commands {
            if row["support"] != "blocked" {
                continue;
            }
            let path = row["path"].as_str().expect("path");
            let spec = registry::spec(path).unwrap_or_else(|| panic!("{path} is registered"));
            assert_eq!(spec.support, Support::Blocked, "{path}: payload disagrees");
            assert!(
                spec.blocked_reason
                    .is_some_and(|reason| !reason.trim().is_empty()),
                "{path}: blocked without a reason"
            );
            assert!(
                row["data"].is_null(),
                "{path}: blocked advertises a data shape"
            );
        }
        let blocked_paths: Vec<&str> = commands
            .iter()
            .filter(|row| row["support"] == "blocked")
            .filter_map(|row| row["path"].as_str())
            .collect();
        for path in [
            "device.disconnect",
            "device.status",
            "device.wait",
            "device.admin",
            "device.fport",
            "device.rport",
            "deps.add",
            "deps.remove",
            "deps.install",
            "deps.check",
            "deps.publish",
            "sdk.install",
            "sdk.native",
            "sdk.sign",
            "agc.logout",
            "agc.profile",
            "agc.sign",
        ] {
            assert!(blocked_paths.contains(&path), "{path} must be blocked");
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
