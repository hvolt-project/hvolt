//! `hvolt test`: run the suites `hvolt.toml` declares.
//!
//! This build implements T1 (declaration + validation) and T3 (read-only UI assertions).
//! The declaration is validated **before** a device connection is opened, so a step this build
//! refuses (`click`, `swipe`, `key`, `input_text`, …) costs zero device calls. There is no
//! `--allow-input` flag and no `device ui input` command yet, by design.

#[path = "../test/mod.rs"]
pub(crate) mod kit;

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::device::{devtools, hdc_proto};
use crate::support::config::AppConfig;
use crate::support::result::{Envelope, Error};

use kit::config;
use kit::run::{self, ConnSource, Options};

/// The parsed `hvolt test` arguments, handed over by the CLI dispatch.
pub(crate) struct TestArgs {
    pub(crate) suites: Vec<String>,
    pub(crate) all: bool,
    pub(crate) json: bool,
    pub(crate) out: Option<PathBuf>,
    pub(crate) device: Option<String>,
}

/// Connect budget: the same order as the other device commands.
const CONNECT_IDLE: Duration = Duration::from_secs(30);

pub(crate) fn run(args: TestArgs) -> Result<(), Error> {
    if args.all && !args.suites.is_empty() {
        return Err(fail(
            args.json,
            kit::usage("use either explicit suite names or --all, not both".to_string()),
        ));
    }
    let toml = Path::new("hvolt.toml");
    if !toml.is_file() {
        return Err(fail(
            args.json,
            kit::usage(format!(
                "{}: no project here (run hvolt test from the project root)",
                toml.display()
            )),
        ));
    }
    let app = AppConfig::from_file(toml)
        .map_err(|error| kit::usage(format!("{}: {error}", toml.display())))
        .map_err(|error| fail(args.json, error))?;
    let declaration = config::load(toml).map_err(|error| fail(args.json, error))?;

    // Planning runs first: this is where an injection step is refused, before any connection.
    let prepared = run::prepare(&declaration, &args.suites, &app.app.bundle)
        .map_err(|error| fail(args.json, error))?;

    // A suite may name its device; a run has one connection, so disagreement must be explicit.
    let device = match args.device {
        Some(device) => Some(device),
        None => {
            let mut declared: Vec<&str> = prepared
                .iter()
                .filter_map(|prepared| prepared.suite.device.as_deref())
                .collect();
            declared.sort_unstable();
            declared.dedup();
            match declared.len() {
                0 => None,
                1 => Some(declared[0].to_string()),
                _ => {
                    return Err(kit::usage(
                        "the selected suites name different devices; pass -d to pick one"
                            .to_string(),
                    ))
                }
            }
        }
    };
    let addr = devtools::target_addr_for(device.as_deref())
        .map_err(|error| Error::new(kit::code("DEVICE.NOT_CONFIGURED"), error))
        .map_err(|error| fail(args.json, error))?;
    let identity = devtools::host_identity()
        .map_err(|error| {
            Error::new(
                kit::code("DEVICE.TRANSPORT"),
                format!("device key: {error}"),
            )
        })
        .map_err(|error| fail(args.json, error))?;
    let mut conn = hdc_proto::open_session(&addr, "Ver: 3.2.0", &identity, CONNECT_IDLE)
        .map_err(|error| Error::new(kit::code("DEVICE.TRANSPORT"), format!("{addr}: {error}")))
        .map_err(|error| fail(args.json, error))?;
    let mut source = ConnSource { conn: &mut conn };
    let options = Options {
        json: args.json,
        out: args.out,
        device: Some(addr),
    };
    run::execute(&prepared, &mut source, &options, &declaration)
}

/// Under `--json` a failure is still one JSON object on stdout: the same contract the device
/// commands follow. The terminal `✗` line and the exit status stay main_entry's job.
fn fail(json: bool, error: Error) -> Error {
    if json {
        let envelope = Envelope::new("test").fail(error.clone());
        println!(
            "{}",
            serde_json::to_string_pretty(&envelope).expect("envelope serialises")
        );
    }
    error
}

/// The skill payload sample: the same producer the runner uses, fed with a synthetic run, so a
/// renamed field fails the schema test instead of drifting from a hand-written copy.
#[cfg(test)]
pub(crate) fn sample_data() -> serde_json::Value {
    run::sample_payload()
}
