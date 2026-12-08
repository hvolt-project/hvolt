// Config and skill: `hvolt config` values and the embedded-document commands.
use crate::support::cli::{ConfigAction, SkillAction};

pub(crate) fn config(action: ConfigAction) {
    match action {
        crate::support::cli::ConfigAction::Get => crate::sdk::manage::config_get(),
        crate::support::cli::ConfigAction::Set { key, value } => {
            crate::sdk::manage::config_set(&key, &value).unwrap_or_else(|e| {
                eprintln!("✗ {}", e);
                crate::support::cli_exit(1);
            });
        }
        crate::support::cli::ConfigAction::Unset { key } => {
            crate::sdk::manage::config_unset(&key).unwrap_or_else(|e| {
                eprintln!("✗ {}", e);
                crate::support::cli_exit(1);
            });
        }
    }
}

pub(crate) fn skill(action: SkillAction) {
    match action {
        crate::support::cli::SkillAction::List {
            plain,
            json,
            verbose,
        } => {
            if plain {
                crate::support::skill::print_list_plain();
            } else if json {
                crate::support::skill::print_list_json();
            } else {
                crate::support::skill::print_list(verbose);
            }
        }
        crate::support::cli::SkillAction::Show { name, json } => {
            if json {
                match crate::support::skill::show_payload(&name) {
                    Some(payload) => println!(
                        "{}",
                        serde_json::to_string_pretty(&payload).expect("show payload serialises")
                    ),
                    None => unknown_skill(&name),
                }
            } else if !crate::support::skill::print_skill(&name) {
                unknown_skill(&name);
            }
        }
        crate::support::cli::SkillAction::Schema { command } => {
            match crate::support::skill::schema_payload(command.as_deref()) {
                Some(payload) => println!(
                    "{}",
                    serde_json::to_string_pretty(&payload).expect("schema payload serialises")
                ),
                None => {
                    eprintln!(
                        "✗ unknown command: {}",
                        command.expect("schema_payload is None only for a named scope")
                    );
                    eprintln!("  paths and verdicts: hvolt skill capabilities");
                    crate::support::cli_exit(1);
                }
            }
        }
        crate::support::cli::SkillAction::Capabilities => {
            let payload = crate::support::skill::capabilities_payload();
            println!(
                "{}",
                serde_json::to_string_pretty(&payload).expect("capabilities payload serialises")
            );
        }
        crate::support::cli::SkillAction::Check => {
            let payload = crate::support::skill::check_payload();
            println!(
                "{}",
                serde_json::to_string_pretty(&payload).expect("check payload serialises")
            );
            if !payload["ok"].as_bool().unwrap_or(false) {
                crate::support::cli_exit(1);
            }
        }
    }
}

/// The unknown-skill exit shared by both show faces.
fn unknown_skill(name: &str) {
    eprintln!("✗ unknown skill: {}", name);
    eprintln!("  available: {}", crate::support::skill::ids().join(", "));
    crate::support::cli_exit(1);
}
