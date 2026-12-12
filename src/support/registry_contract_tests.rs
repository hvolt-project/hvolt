// Command-contract snapshot: the registry table, the payload shapes and the capability ids
// are the contract scripts and skill payloads read by hand; this test freezes them so a
// change lands as a deliberate, readable diff instead of a silent drift.
//
// Read-only by default. After a deliberate contract change, regenerate with
//   HVOLT_UPDATE_SNAPSHOT=1 cargo test --lib registry_contract
// and review the diff of src/support/registry-contract.json like any code change.
//
// The snapshot lives under `src/support/` so it is tracked: `tests/` is a git-ignored
// symlink in this checkout, so a fixture there would never reach a commit.
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde_json::{json, Value};

use crate::support::{registry, shapes};

const FIXTURE_REL: &str = "src/support/registry-contract.json";

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(FIXTURE_REL)
}

/// The deterministic contract: every command path with its support status, payload shape id,
/// event ids and capability ids; the capability rows with the commands that declare them; and
/// the shape/event dictionaries. Sorted everywhere, no timestamps, no machine paths.
fn contract() -> Value {
    let mut commands: Vec<Value> = registry::COMMANDS
        .iter()
        .map(|row| {
            let mut events: Vec<&str> = row.events.to_vec();
            events.sort_unstable();
            let mut capabilities: Vec<&str> = row.capabilities.to_vec();
            capabilities.sort_unstable();
            json!({
                "path": row.path,
                "support": row.support.as_str(),
                "data": row.data,
                "events": events,
                "capabilities": capabilities,
            })
        })
        .collect();
    commands.sort_by(|a, b| a["path"].as_str().unwrap().cmp(b["path"].as_str().unwrap()));

    let mut capability_rows: Vec<Value> = registry::CAPABILITIES
        .iter()
        .map(|row| {
            let mut users = registry::capability_commands(row.id);
            users.sort_unstable();
            json!({ "id": row.id, "commands": users })
        })
        .collect();
    capability_rows.sort_by(|a, b| a["id"].as_str().unwrap().cmp(b["id"].as_str().unwrap()));

    let mut shape_ids: Vec<&str> = shapes::shapes().iter().map(|s| s.id).collect();
    shape_ids.sort_unstable();
    let mut event_ids: Vec<&str> = shapes::events().iter().map(|e| e.id).collect();
    event_ids.sort_unstable();

    json!({
        "schema": "hvolt.registry-contract/v1",
        "command_count": commands.len(),
        "capability_count": capability_rows.len(),
        "shape_count": shape_ids.len(),
        "event_count": event_ids.len(),
        "commands": commands,
        "capabilities": capability_rows,
        "shapes": shape_ids,
        "events": event_ids,
    })
}

fn pretty(value: &Value) -> String {
    let mut text = serde_json::to_string_pretty(value).expect("the contract is one JSON object");
    text.push('\n');
    text
}

/// The readable face of a drift: per command path what the snapshot says vs what the table
/// answers, then the dictionary sets. A pure byte diff would say "line 402 differs"; this
/// says which command changed which field.
fn report_diff(frozen: &str, current: &Value) {
    let snap: Value = match serde_json::from_str(frozen) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("snapshot is not valid JSON: {error}");
            return;
        }
    };
    eprintln!("--- command contract drift ---");
    if snap["schema"] != current["schema"] {
        eprintln!(
            "schema: snapshot={} generated={}",
            snap["schema"], current["schema"]
        );
    }
    for key in [
        "command_count",
        "capability_count",
        "shape_count",
        "event_count",
    ] {
        if snap[key] != current[key] {
            eprintln!("{key}: snapshot={} generated={}", snap[key], current[key]);
        }
    }

    let snap_commands: BTreeMap<&str, &Value> = snap["commands"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| (row["path"].as_str().unwrap_or("?"), row))
                .collect()
        })
        .unwrap_or_default();
    let gen_commands: BTreeMap<&str, &Value> = current["commands"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| (row["path"].as_str().unwrap_or("?"), row))
                .collect()
        })
        .unwrap_or_default();

    for path in snap_commands
        .keys()
        .chain(gen_commands.keys())
        .collect::<std::collections::BTreeSet<_>>()
    {
        match (snap_commands.get(path), gen_commands.get(path)) {
            (None, Some(_)) => eprintln!("+ {path} (not in the snapshot)"),
            (Some(_), None) => eprintln!("- {path} (in the snapshot, gone from the table)"),
            (Some(snap_row), Some(gen_row)) => {
                for field in ["support", "data"] {
                    if snap_row[field] != gen_row[field] {
                        eprintln!(
                            "~ {path}.{field}: snapshot={} generated={}",
                            snap_row[field], gen_row[field]
                        );
                    }
                }
                for field in ["events", "capabilities"] {
                    let a = snap_row[field].as_array().cloned().unwrap_or_default();
                    let b = gen_row[field].as_array().cloned().unwrap_or_default();
                    for missing in a.iter().filter(|item| !b.contains(item)) {
                        eprintln!("~ {path}.{field}: snapshot-only {missing}");
                    }
                    for added in b.iter().filter(|item| !a.contains(item)) {
                        eprintln!("~ {path}.{field}: generated-only {added}");
                    }
                }
            }
            (None, None) => unreachable!("both sides came from the same key set"),
        }
    }

    for key in ["capabilities", "shapes", "events"] {
        let a = snap[key].as_array().cloned().unwrap_or_default();
        let b = current[key].as_array().cloned().unwrap_or_default();
        for missing in a.iter().filter(|item| !b.contains(item)) {
            eprintln!("~ {key}: snapshot-only {missing}");
        }
        for added in b.iter().filter(|item| !a.contains(item)) {
            eprintln!("~ {key}: generated-only {added}");
        }
    }
    eprintln!("-------------------------------");
}

#[test]
fn the_command_contract_matches_the_frozen_snapshot() {
    let current = contract();
    let text = pretty(&current);
    let path = fixture_path();

    if std::env::var("HVOLT_UPDATE_SNAPSHOT").as_deref() == Ok("1") {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create the fixture directory");
        }
        fs::write(&path, &text).expect("write the snapshot");
        eprintln!(
            "snapshot rewritten: {} ({} bytes)",
            path.display(),
            text.len()
        );
        return;
    }

    assert!(
        path.is_file(),
        "snapshot missing: {}; set HVOLT_UPDATE_SNAPSHOT=1 to write it",
        path.display()
    );
    let frozen = fs::read_to_string(&path).expect("read the snapshot");
    if frozen != text {
        report_diff(&frozen, &current);
        panic!(
            "command contract drifted from the frozen snapshot; after a deliberate change run \
             HVOLT_UPDATE_SNAPSHOT=1 cargo test --lib registry_contract and review the diff"
        );
    }
}
