// Config and skill: `hvolt config` values and the embedded-document commands.
use crate::support::cli::{ConfigAction, SkillAction};

pub(crate) fn config(action: ConfigAction) {
    match action {
        crate::support::cli::ConfigAction::Get => crate::sdk::manage::config_get(),
        crate::support::cli::ConfigAction::Set { key, value } => {
            crate::sdk::manage::config_set(&key, &value)
                .unwrap_or_else(|e| crate::support::cli::fail("CLI.USAGE", e));
        }
        crate::support::cli::ConfigAction::Unset { key } => {
            crate::sdk::manage::config_unset(&key)
                .unwrap_or_else(|e| crate::support::cli::fail("CLI.USAGE", e));
        }
    }
}

pub(crate) fn skill(action: SkillAction) {
    let json = crate::support::cli::json_requested();
    match action {
        crate::support::cli::SkillAction::List { plain, verbose } => {
            if plain {
                crate::support::skill::print_list_plain();
            } else if json {
                crate::support::skill::print_list_json();
            } else {
                crate::support::skill::print_list(verbose);
            }
        }
        crate::support::cli::SkillAction::Show { name } => {
            if json {
                match crate::support::skill::show_payload(&name) {
                    Some(payload) => crate::support::cli::emit_value(&payload),
                    None => unknown_skill(&name),
                }
            } else if !crate::support::skill::print_skill(&name) {
                unknown_skill(&name);
            }
        }
        crate::support::cli::SkillAction::Schema { command } => {
            match crate::support::skill::schema_payload(command.as_deref()) {
                Some(payload) => crate::support::cli::emit_value(&payload),
                None => crate::support::cli::fail(
                    "CLI.USAGE",
                    format!(
                        "unknown command: {} — paths and verdicts: hvolt skill capabilities",
                        command.expect("schema_payload is None only for a named scope")
                    ),
                ),
            }
        }
        crate::support::cli::SkillAction::Capabilities => {
            let payload = crate::support::skill::capabilities_payload();
            crate::support::cli::emit_value(&payload);
        }
        crate::support::cli::SkillAction::Check => {
            let payload = crate::support::skill::check_payload();
            crate::support::cli::emit_value(&payload);
            if !payload["ok"].as_bool().unwrap_or(false) {
                crate::support::cli::exit_with_code("GATE.FINDINGS");
            }
        }
    }
}

/// The unknown-skill exit shared by both show faces.
fn unknown_skill(name: &str) -> ! {
    crate::support::cli::fail(
        "CLI.USAGE",
        format!(
            "unknown skill: {name} — available: {}",
            crate::support::skill::ids().join(", ")
        ),
    )
}
