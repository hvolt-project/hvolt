//! `hvolt analyze`: read one artifact and print what it contains. Offline by construction: the
//! command opens no device session and never injects input. The mode flags short-circuit the
//! auto-detection: `--elf-sign` (verify a sign block), `--disasm` (a PANDA `.abc`, one line per
//! instruction), `--lint` (hvolt's ArkTS rule table over `.ets`/`.ts`), `--dwarf` (the DWARF 4
//! line tables, variables and inlined subroutines of an ELF) and `--symbolize ADDR` (address →
//! function/file:line with the inline chain, `llvm-addr2line -f -i`'s answer). `--out FILE` is the
//! one opt-in write: it puts the `hvolt.analyze.report/v1` document on disk and nothing else.

use std::path::Path;
use std::path::PathBuf;

use serde_json::Value;

use crate::sign::elf_sign::inspect_elf_signature;
use crate::sign::elf_sign::ElfSignatureInfo;
use crate::support::result::Envelope;
use crate::support::result::Error;

#[path = "../analyze/mod.rs"]
pub(crate) mod kit;

/// The version tag the `--elf-sign` payload carries in `data.schema`.
const ELF_SIGN_SCHEMA_V1: &str = "hvolt.analyze.elf-sign/v1";

/// The mode flags one `analyze` call carries. At most one mode is set; clap's
/// `conflicts_with_all` keeps the command line honest and this struct is the one place a new
/// mode is threaded through.
pub(crate) struct Modes {
    pub(crate) elf_sign: bool,
    pub(crate) disasm: bool,
    pub(crate) lint: bool,
    pub(crate) rawheap: bool,
    pub(crate) rawheap_json: bool,
    pub(crate) idl: bool,
    pub(crate) taihe: bool,
    pub(crate) syscap: Option<String>,
    pub(crate) compare_with: Option<PathBuf>,
    pub(crate) dwarf: bool,
    pub(crate) symbolize: Vec<String>,
}

/// Entry point for
/// `hvolt analyze <path> [--elf-sign | --disasm | --lint | --rawheap | --rawheap-json | --idl |
/// --taihe | --syscap <op>] [--out FILE] [--compare-with FILE] [--json]`.
pub(crate) fn run(path: &str, modes: Modes, out: Option<&Path>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    if modes.elf_sign {
        return elf_sign_run(path);
    }
    if modes.disasm {
        return disasm_run(path, out);
    }
    if modes.lint {
        return lint_run(path, out);
    }
    if modes.rawheap {
        return rawheap_run(path, out);
    }
    if modes.rawheap_json {
        return rawheap_json_run(path, out);
    }
    if modes.idl {
        return idl_run(path, out);
    }
    if modes.taihe {
        return taihe_run(path, out);
    }
    if let Some(op) = modes.syscap.as_deref() {
        return syscap_run(path, op, modes.compare_with.as_deref(), out);
    }
    if modes.dwarf {
        return dwarf_run(path, out);
    }
    if !modes.symbolize.is_empty() {
        return symbolize_run(path, &modes.symbolize, out);
    }
    let started = std::time::Instant::now();
    let report = match kit::analyze(Path::new(path)) {
        Ok(report) => report,
        Err(error) => {
            if json {
                let envelope = Envelope::new("analyze")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                crate::support::cli::emit(&envelope);
            }
            return Err(error);
        }
    };
    if let Some(out) = out {
        let document = kit::report::build(Path::new(path), &report)?;
        write_report(out, &document)?;
    }
    if json {
        let envelope = Envelope::new("analyze")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(with_mode("auto", report.data));
        crate::support::cli::emit(&envelope);
    } else {
        summary(&report);
    }
    Ok(())
}

/// `hvolt analyze <file> --elf-sign`: verify the trailing ELF sign block and report it.
///
/// Read-only: the bytes are read once, `hapsigner` verifies them in-process, and no process is
/// spawned (the SDK `verify-app` binary is not an oracle here). An unsigned or non-ELF input is
/// a contract error, never a panic and never a partial payload.
fn elf_sign_run(path: &str) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let data = match elf_sign_data(Path::new(path)) {
        Ok(data) => data,
        Err(error) => {
            if json {
                let envelope = Envelope::new("analyze")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                crate::support::cli::emit(&envelope);
            }
            return Err(error);
        }
    };
    if json {
        let envelope = Envelope::new("analyze")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(with_mode("elf-sign", data));
        crate::support::cli::emit(&envelope);
    } else {
        elf_sign_summary(&data);
    }
    Ok(())
}

/// Read `path` once, verify its sign block, and project the facts into the payload.
fn elf_sign_data(path: &Path) -> Result<Value, Error> {
    let bytes = std::fs::read(path).map_err(|error| {
        Error::new(
            kit::code("ANALYZE.INPUT"),
            format!("cannot read `{}`: {error}", path.display()),
        )
    })?;
    let info = inspect_elf_signature(&bytes)
        .map_err(|detail| Error::new(kit::code("ANALYZE.ELF"), detail))?;
    let input = kit::Input {
        path: path.to_path_buf(),
        bytes: bytes.len() as u64,
        sha256: kit::sha256_hex(&bytes),
        format: "elf".to_string(),
    };
    Ok(elf_sign_payload(&input, &info))
}

/// One `hvolt.analyze.elf-sign/v1` payload: the input identity plus what the block proves.
fn elf_sign_payload(input: &kit::Input, info: &ElfSignatureInfo) -> Value {
    serde_json::json!({
        "schema": ELF_SIGN_SCHEMA_V1,
        "input": kit::input_value(input),
        "signed": info.signed,
        "format": info.format,
        "algorithm": info.algorithm,
        "certificate_count": info.certificate_count as u64,
        "has_profile": info.has_profile,
        "signing_block_version": info.signing_block_version,
        "property_count": info.property_count as u64,
    })
}

fn elf_sign_summary(data: &Value) {
    let input = &data["input"];
    println!(
        "input: {} ({} bytes, sha256 {})",
        text(input, "path"),
        input["bytes"].as_u64().unwrap_or(0),
        text(input, "sha256")
    );
    println!(
        "signed: yes ({} format, {} certificate(s), profile {}, {} property block(s))",
        text(data, "format"),
        data["certificate_count"].as_u64().unwrap_or(0),
        if data["has_profile"].as_bool().unwrap_or(false) {
            "yes"
        } else {
            "no"
        },
        data["property_count"].as_u64().unwrap_or(0)
    );
    println!(
        "algorithm: {}",
        data["algorithm"]
            .as_str()
            .unwrap_or("not reported by the profile")
    );
    println!(
        "signing block version: {}",
        data["signing_block_version"]
            .as_u64()
            .map(|version| version.to_string())
            .unwrap_or_else(|| "not reported for ELF".to_string())
    );
}

/// `hvolt analyze <file.abc> --disasm`: one `.record`/`.class`/`.method` section, one line per
/// instruction. `--json` answers with the `hvolt.analyze.disasm/v1` payload instead.
fn disasm_run(path: &str, out: Option<&Path>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let disassembly = match kit::disasm::disassemble(Path::new(path)) {
        Ok(disassembly) => disassembly,
        Err(error) => {
            if json {
                let envelope = Envelope::new("analyze")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                crate::support::cli::emit(&envelope);
            }
            return Err(error);
        }
    };
    if let Some(out) = out {
        let document = kit::report::document_for("abc-disasm", &disassembly.data);
        write_report(out, &document)?;
    }
    if json {
        let envelope = Envelope::new("analyze")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(with_mode("disasm", disassembly.data));
        crate::support::cli::emit(&envelope);
    } else {
        print!("{}", disassembly.text);
    }
    Ok(())
}

/// The payload with the mode named.
///
/// `command` stays the registry path (`analyze`): the flag that selected the mode is data, not a
/// command. It used to be the other way round (`command: "analyze.lint"`), and no such command
/// path existed to query.
fn with_mode(mode: &str, mut data: Value) -> Value {
    if let Value::Object(map) = &mut data {
        map.insert("mode".to_string(), Value::String(mode.to_string()));
    }
    data
}

/// `hvolt analyze <path> --lint`: the reference's canonical console lines, one per diagnostic
/// (`<severity> <code> <file>:<line>:<col> <message>`). `--json` answers with the codelinter
/// shape (`filePath`/`messages[]`/`errorCount`/`warningCount`).
fn lint_run(path: &str, out: Option<&Path>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let lint = match kit::arkts::lint(Path::new(path)) {
        Ok(lint) => lint,
        Err(error) => {
            if json {
                let envelope = Envelope::new("analyze")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                crate::support::cli::emit(&envelope);
            }
            return Err(error);
        }
    };
    for warning in &lint.warnings {
        eprintln!("warning: {warning}");
    }
    if let Some(out) = out {
        let document = kit::report::document_for("arkts-lint", &lint.data);
        write_report(out, &document)?;
    }
    if json {
        let envelope = Envelope::new("analyze")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(with_mode("lint", lint.data));
        crate::support::cli::emit(&envelope);
    } else {
        print!("{}", lint.text);
    }
    Ok(())
}

/// `hvolt analyze <elf> --dwarf`: the read-only DWARF 4 report (compilation units, line tables,
/// variables, inlined subroutines) the ELF summary leaves out.
fn dwarf_run(path: &str, out: Option<&Path>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let report = match kit::dwarf::analyze(Path::new(path)) {
        Ok(report) => report,
        Err(error) => {
            if json {
                let envelope = Envelope::new("analyze")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                crate::support::cli::emit(&envelope);
            }
            return Err(error);
        }
    };
    for warning in report
        .data
        .get("warnings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        eprintln!("warning: {warning}");
    }
    if let Some(out) = out {
        let document = kit::report::build(Path::new(path), &report)?;
        write_report(out, &document)?;
    }
    if json {
        let envelope = Envelope::new("analyze")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(with_mode("dwarf", report.data));
        crate::support::cli::emit(&envelope);
    } else {
        dwarf_summary(&report);
    }
    Ok(())
}

/// `hvolt analyze <elf> --symbolize 0x…`: `llvm-addr2line -f -i`'s answer, read from the DWARF 4
/// line table and the innermost subprogram/inlined-subroutine chain.
fn symbolize_run(path: &str, addresses: &[String], out: Option<&Path>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let report = match kit::dwarf::symbolize(Path::new(path), addresses) {
        Ok(report) => report,
        Err(error) => {
            if json {
                let envelope = Envelope::new("analyze")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                crate::support::cli::emit(&envelope);
            }
            return Err(error);
        }
    };
    for warning in report
        .data
        .get("warnings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        eprintln!("warning: {warning}");
    }
    if let Some(out) = out {
        let document = kit::report::build(Path::new(path), &report)?;
        write_report(out, &document)?;
    }
    if json {
        let envelope = Envelope::new("analyze")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(with_mode("symbolize", report.data));
        crate::support::cli::emit(&envelope);
    } else {
        symbolize_text(&report);
    }
    Ok(())
}

/// The console form of `--dwarf`: one file line, then one line per listed unit and its first
/// samples. The JSON payload keeps the complete numbers; this view is for a terminal.
fn dwarf_summary(report: &kit::Report) {
    let elf = &report.data["elf"];
    let dwarf = &elf["dwarf"];
    let versions: Vec<String> = dwarf["versions"]
        .as_array()
        .map(|versions| versions.iter().map(number_of).collect())
        .unwrap_or_default();
    println!(
        "dwarf: versions [{}]; {} compilation units, {} line ranges, {} variables, {} inlined subroutines",
        versions.join(", "),
        dwarf["unit_count"].as_u64().unwrap_or(0),
        dwarf["line_row_count"].as_u64().unwrap_or(0),
        dwarf["variable_count"].as_u64().unwrap_or(0),
        dwarf["inlined_subroutine_count"].as_u64().unwrap_or(0)
    );
    for unit in dwarf["units"].as_array().into_iter().flatten() {
        println!(
            "unit {} {}: {} dies, {} ranges, {} line ranges, {} variables, {} inlined",
            text(unit, "offset"),
            unit["name"].as_str().unwrap_or("<anonymous>"),
            unit["die_count"].as_u64().unwrap_or(0),
            unit["range_count"].as_u64().unwrap_or(0),
            unit["line_rows"].as_u64().unwrap_or(0),
            unit["variables"].as_u64().unwrap_or(0),
            unit["inlined_subroutines"].as_u64().unwrap_or(0)
        );
        for variable in unit["variable_samples"]
            .as_array()
            .into_iter()
            .flatten()
            .take(8)
        {
            println!(
                "  variable {} {} @ {}:{}",
                variable["name"].as_str().unwrap_or("?"),
                variable["type"].as_str().unwrap_or("?"),
                variable["file"].as_str().unwrap_or("?"),
                variable["line"].as_u64().unwrap_or(0)
            );
        }
        for inline in unit["inline_samples"]
            .as_array()
            .into_iter()
            .flatten()
            .take(8)
        {
            println!(
                "  inline {} called at {}:{}",
                inline["name"].as_str().unwrap_or("?"),
                inline["call_file"].as_str().unwrap_or("?"),
                inline["call_line"].as_u64().unwrap_or(0)
            );
        }
    }
}

/// The console form of `--symbolize`: frames innermost first, the way `llvm-addr2line -f -i`
/// prints them.
fn symbolize_text(report: &kit::Report) {
    let addresses = &report.data["elf"]["symbolization"]["addresses"];
    for address in addresses.as_array().into_iter().flatten() {
        let location = |frame: &Value| {
            let file = frame["file"].as_str().unwrap_or("??");
            match frame["line"].as_u64() {
                Some(line) => format!("{file}:{line}"),
                None => file.to_string(),
            }
        };
        let frames: Vec<&Value> = address["frames"].as_array().into_iter().flatten().collect();
        if !address["found"].as_bool().unwrap_or(false) || frames.is_empty() {
            println!(
                "{}: no DWARF unit covers this address",
                text(address, "address")
            );
            continue;
        }
        println!("{}: {} frame(s)", text(address, "address"), frames.len());
        for frame in frames {
            println!(
                "  {} {}{}",
                frame["function"].as_str().unwrap_or("??"),
                location(frame),
                if frame["inlined"].as_bool().unwrap_or(false) {
                    " [inlined]"
                } else {
                    ""
                }
            );
        }
    }
}

/// One JSON value as display text: a string as-is, a number by its digits.
fn number_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}
/// `hvolt analyze <file.rawheap> --rawheap`: the container report (version, embedded metadata
/// model, section table). Read-only; `--out` writes the same facts as a JSON document.
fn rawheap_run(path: &str, out: Option<&Path>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let answer = match kit::rawheap::report(Path::new(path)) {
        Ok(answer) => answer,
        Err(error) => {
            if json {
                let envelope = Envelope::new("analyze")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                crate::support::cli::emit(&envelope);
            }
            return Err(error);
        }
    };
    if let Some(out) = out {
        let document = kit::report::document_for("rawheap", &answer.data);
        write_report(out, &document)?;
    }
    if json {
        let envelope = Envelope::new("analyze")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(with_mode("rawheap", answer.data));
        crate::support::cli::emit(&envelope);
    } else {
        print!("{}", answer.text);
    }
    Ok(())
}

/// `hvolt analyze <file.rawheap> --rawheap-json`: the embedded metadata JSON (the model the V8
/// tool's `--translate-json` path works from).
fn rawheap_json_run(path: &str, out: Option<&Path>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let answer = match kit::rawheap::metadata(Path::new(path)) {
        Ok(answer) => answer,
        Err(error) => {
            if json {
                let envelope = Envelope::new("analyze")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                crate::support::cli::emit(&envelope);
            }
            return Err(error);
        }
    };
    if let Some(out) = out {
        let document = kit::report::document_for("rawheap-metadata", &answer.data);
        write_report(out, &document)?;
    }
    if json {
        let envelope = Envelope::new("analyze")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(with_mode("rawheap-json", answer.data));
        crate::support::cli::emit(&envelope);
    } else {
        print!("{}", answer.text);
    }
    Ok(())
}

/// `hvolt analyze <file.idl> --idl`: parse and dump the module (the `--dump-ast` half).
fn idl_run(path: &str, out: Option<&Path>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let module = match kit::idl::parse_file(Path::new(path)) {
        Ok(module) => module,
        Err(error) => {
            if json {
                let envelope = Envelope::new("analyze")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                crate::support::cli::emit(&envelope);
            }
            return Err(error);
        }
    };
    if let Some(out) = out {
        let document = kit::report::document_for("idl-ast", &module.data);
        write_report(out, &document)?;
    }
    if json {
        let envelope = Envelope::new("analyze")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(with_mode("idl", module.data));
        crate::support::cli::emit(&envelope);
    } else {
        print!("{}", module.text);
    }
    Ok(())
}

/// `hvolt analyze <file.taihe> --taihe`: parse and dump the module (the grammar half).
fn taihe_run(path: &str, out: Option<&Path>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let module = match kit::taihe::parse_file(Path::new(path)) {
        Ok(module) => module,
        Err(error) => {
            if json {
                let envelope = Envelope::new("analyze")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                crate::support::cli::emit(&envelope);
            }
            return Err(error);
        }
    };
    if let Some(out) = out {
        let document = kit::report::document_for("taihe-ast", &module.data);
        write_report(out, &document)?;
    }
    if json {
        let envelope = Envelope::new("analyze")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(with_mode("taihe", module.data));
        crate::support::cli::emit(&envelope);
    } else {
        print!("{}", module.text);
    }
    Ok(())
}

/// `hvolt analyze <image> --syscap decode|encode|compare`.
///
/// `encode` takes `--out <FILE>` for the image; `compare` takes `--compare-with <FILE>` for the
/// app's `rpcid.sc`; the other two modes are read-only and `--out` writes their JSON answer.
fn syscap_run(
    path: &str,
    operation: &str,
    compare_with: Option<&Path>,
    out: Option<&Path>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let answer = match operation {
        "decode" => kit::syscap::decode(Path::new(path)),
        "encode" => kit::syscap::encode(Path::new(path), out),
        "compare" => match compare_with {
            Some(other) => kit::syscap::compare(Path::new(path), other),
            None => Err(Error::new(
                kit::code("ANALYZE.SYSCAP"),
                "`--syscap compare` needs `--compare-with <FILE>` for the app's rpcid.sc"
                    .to_string(),
            )),
        },
        other => Err(Error::new(
            kit::code("ANALYZE.SYSCAP"),
            format!("unknown `--syscap` operation `{other}`: expected decode, encode or compare"),
        )),
    };
    let answer = match answer {
        Ok(answer) => answer,
        Err(error) => {
            if json {
                let envelope = Envelope::new("analyze")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                crate::support::cli::emit(&envelope);
            }
            return Err(error);
        }
    };
    if operation != "encode" {
        if let Some(out) = out {
            let document = kit::report::document_for(&format!("syscap-{operation}"), &answer.data);
            write_report(out, &document)?;
        }
    }
    if json {
        let envelope = Envelope::new("analyze")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(with_mode("syscap", answer.data));
        crate::support::cli::emit(&envelope);
    } else {
        print!("{}", answer.text);
    }
    Ok(())
}

/// Put one report document on disk and print its identity line.
fn write_report(out: &Path, document: &Value) -> Result<(), Error> {
    let written = kit::report::write(out, document)?;
    // The report file is the one thing this read-only command writes, so the envelope names it.
    crate::ffi::report::artifact(&out.display().to_string(), written);
    println!(
        "report: {} ({written} bytes, schema {})",
        out.display(),
        document["schema"].as_str().unwrap_or("-")
    );
    Ok(())
}

fn summary(report: &kit::Report) {
    let data = &report.data;
    println!("kind: {}", text(data, "kind"));
    if text(data, "kind") == "trace" {
        println!(
            "skipped: {} comment/legend lines, {} blank lines",
            report.comments, report.blanks
        );
    }
    let input = &data["input"];
    println!(
        "input: {} ({} bytes, sha256 {}, {})",
        text(input, "path"),
        input["bytes"].as_u64().unwrap_or(0),
        text(input, "sha256"),
        text(input, "format")
    );
    if let Some(warnings) = data["warnings"].as_array() {
        for warning in warnings {
            if let Some(line) = warning.as_str() {
                println!("warning: {line}");
            }
        }
    }
    match text(data, "kind").as_str() {
        "trace" => {
            let trace = &data["trace"];
            let range = &trace["time_range"];
            println!(
                "trace: {} events, {} tasks, {} cpus; span {} ms ({} .. {} ms)",
                trace["event_count"].as_u64().unwrap_or(0),
                trace["task_count"].as_u64().unwrap_or(0),
                trace["cpu_count"].as_u64().unwrap_or(0),
                range["span_ms"].as_u64().unwrap_or(0),
                range["start_ms"].as_u64().unwrap_or(0),
                range["end_ms"].as_u64().unwrap_or(0)
            );
            println!("payload: {}", text(trace, "ftrace_path"));
            if let Some(events) = trace["events"].as_array() {
                let top: Vec<String> = events
                    .iter()
                    .take(5)
                    .map(|event| {
                        format!(
                            "{}={}",
                            text(event, "name"),
                            event["count"].as_u64().unwrap_or(0)
                        )
                    })
                    .collect();
                if !top.is_empty() {
                    println!("top events: {}", top.join(", "));
                }
            }
            println!(
                "unparsed lines: {}",
                trace["unparsed_lines"].as_u64().unwrap_or(0)
            );
        }
        "perf" => {
            let perf = &data["perf"];
            let samples = perf["samples"].as_u64().unwrap_or(0);
            match (perf["duration_s"].as_u64(), perf["interval_ms"].as_u64()) {
                (Some(duration), Some(interval)) => println!(
                    "perf: {samples} samples ({interval} ms interval, {duration} s requested)"
                ),
                _ => println!("perf: {samples} samples"),
            }
            if let Some(series) = perf["series"].as_array() {
                for row in series.iter().take(8) {
                    println!(
                        "  {}: min {} / max {} / avg {} {} ({} samples, last {})",
                        text(row, "name"),
                        text(row, "min"),
                        text(row, "max"),
                        text(row, "avg"),
                        text(row, "unit"),
                        row["count"].as_u64().unwrap_or(0),
                        text(row, "last")
                    );
                }
            }
            if perf["truncated"].as_bool().unwrap_or(false) {
                println!("note: the run is marked truncated");
            }
        }
        "diag" => {
            let diag = &data["diag"];
            println!(
                "diag: {} members, {} bytes, {} failed sections",
                diag["members"].as_u64().unwrap_or(0),
                diag["bytes"].as_u64().unwrap_or(0),
                diag["failed_count"].as_u64().unwrap_or(0)
            );
            if let Some(names) = diag["names"].as_array() {
                let listed: Vec<&str> = names.iter().filter_map(Value::as_str).take(8).collect();
                if !listed.is_empty() {
                    println!("members: {}", listed.join(", "));
                }
            }
        }
        "elf" => {
            let elf = &data["elf"];
            println!(
                "elf: {} {} {} ({}) {} ({}), {} sections, {} symbols in {} tables",
                text(elf, "class"),
                text(elf, "endian"),
                text(elf, "machine"),
                number_text(elf, "machine_id"),
                text(elf, "type"),
                number_text(elf, "type_id"),
                number_text(elf, "section_count"),
                number_text(elf, "symbol_count"),
                number_text(elf, "symbol_tables")
            );
            if let Some(build_id) = elf["build_id"].as_str() {
                println!("build-id: {build_id}");
            }
            if let Some(sections) = elf["sections"].as_array() {
                let listed: Vec<String> = sections
                    .iter()
                    .take(8)
                    .map(|section| {
                        format!("{}={}", text(section, "name"), number_text(section, "size"))
                    })
                    .collect();
                if !listed.is_empty() {
                    println!("sections: {}", listed.join(", "));
                }
            }
            if let Some(symbols) = elf["symbols"].as_array() {
                let listed: Vec<&str> = symbols.iter().filter_map(Value::as_str).take(8).collect();
                if !listed.is_empty() {
                    println!("symbols: {}", listed.join(", "));
                }
            }
        }
        "abc" => {
            let abc = &data["abc"];
            println!(
                "abc: version {} records {} classes {} methods {} strings {} bytes {} parseable {}",
                text(abc, "version"),
                number_text(abc, "records"),
                number_text(abc, "classes"),
                number_text(abc, "methods"),
                number_text(abc, "strings"),
                number_text(abc, "bytes"),
                abc["parseable"].as_bool().unwrap_or(false)
            );
            let conflicts = [
                ("record", number_text(abc, "record_conflicts")),
                ("class", number_text(abc, "class_conflicts")),
                ("method", number_text(abc, "method_conflicts")),
                ("string", number_text(abc, "string_anomalies")),
            ];
            let nonzero: Vec<String> = conflicts
                .iter()
                .filter(|(_, count)| count != "0")
                .map(|(name, count)| format!("{name} {count}"))
                .collect();
            if !nonzero.is_empty() {
                println!("conflicts: {}", nonzero.join(", "));
            }
        }
        "package" => {
            let package = &data["package"];
            println!(
                "package: {} entries, {} bytes, {} compressed (ratio {})",
                package["entries"].as_u64().unwrap_or(0),
                package["bytes"].as_u64().unwrap_or(0),
                package["compressed_bytes"].as_u64().unwrap_or(0),
                text(package, "compression_ratio")
            );
            if package["module"].is_object() {
                println!(
                    "module: bundle {} version {} minAPI {} targetAPI {}",
                    text(&package["module"], "bundle"),
                    text(&package["module"], "version"),
                    number_text(&package["module"], "minAPIVersion"),
                    number_text(&package["module"], "targetAPIVersion")
                );
            }
            if package["pack"].is_object() {
                println!(
                    "pack: {} ({})",
                    text(&package["pack"], "package"),
                    text(&package["pack"], "type")
                );
            }
            if let Some(abis) = package["abis"].as_array() {
                let listed: Vec<&str> = abis.iter().filter_map(Value::as_str).collect();
                println!(
                    "abis: {}",
                    if listed.is_empty() {
                        "none".to_string()
                    } else {
                        listed.join(", ")
                    }
                );
            }
            println!(
                "resources.index: {}",
                if package["resource_index"].as_bool().unwrap_or(false) {
                    "present"
                } else {
                    "absent"
                }
            );
            if let Some(duplicates) = package["duplicate_entries"].as_array() {
                let listed: Vec<&str> = duplicates.iter().filter_map(Value::as_str).collect();
                if !listed.is_empty() {
                    println!("duplicate entries: {}", listed.join(", "));
                }
            }
        }
        _ => {}
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn number_text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_u64)
        .map(|number| number.to_string())
        .unwrap_or_default()
}

/// The skill payload sample: the same producer a real trace report uses, fed with synthetic
/// counts, so the registry gate and the skill document cannot drift from the shape.
#[cfg(test)]
pub(crate) fn sample_data() -> Value {
    kit::sample_payload()
}

/// The skill payload sample for `analyze --elf-sign`: one profile-signed ELF, reported through
/// the same projection a real invocation uses.
#[cfg(test)]
pub(crate) fn sample_elf_sign_data() -> Value {
    let input = kit::Input {
        path: std::path::PathBuf::from("libs/arm64-v8a/libentry.so"),
        bytes: 4_821_333,
        sha256: "9f2c6a19b3e4d7c08152a6b4c3d0e1f2a3b4c5d6e7f809a1b2c3d4e5f6a7b8c9".to_string(),
        format: "elf".to_string(),
    };
    elf_sign_payload(
        &input,
        &ElfSignatureInfo {
            signed: true,
            format: "Elf".to_string(),
            algorithm: Some("SHA256withECDSA".to_string()),
            certificate_count: 1,
            has_profile: true,
            signing_block_version: None,
            property_count: 0,
        },
    )
}

#[cfg(test)]
mod elf_sign_tests {
    use super::*;
    use std::path::PathBuf;

    /// ELF magic followed by bytes that are not a sign head: the verifier refuses it as unsigned.
    const UNSIGNED_ELF: &[u8] =
        b"\x7fELF\x02\x01\x01\0hvolt cli elf fixture padded to thirty-two bytes";

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let base = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("target"));
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = base
                .join("cli-analyze-tests")
                .join(format!("{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&path).expect("scratch directory");
            Self { path }
        }

        fn file(&self, name: &str, body: &[u8]) -> PathBuf {
            let path = self.path.join(name);
            std::fs::write(&path, body).expect("fixture");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn the_payload_satisfies_its_registered_shape() {
        let data = sample_elf_sign_data();
        assert_eq!(data["schema"], ELF_SIGN_SCHEMA_V1);
        assert_eq!(data["signed"], true);
        assert_eq!(data["format"], "Elf");
        assert_eq!(data["certificate_count"], 1);
        assert_eq!(data["has_profile"], true);
        assert!(data["signing_block_version"].is_null());
        let shape = crate::support::shapes::shape("analyze.elf-sign.data").expect("shape row");
        let schema = crate::support::registry_schema::render(shape);
        crate::support::registry_schema::validate(&data, &schema)
            .unwrap_or_else(|problems| panic!("payload violates its shape: {problems:?}"));
    }

    #[test]
    fn an_unsigned_elf_is_a_contract_error() {
        let scratch = Scratch::new("unsigned");
        let path = scratch.file("unsigned.elf", UNSIGNED_ELF);
        let error = elf_sign_data(&path).expect_err("unsigned ELF must fail");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.ELF");
        assert!(error.to_string().contains("not signed"), "{error}");
        assert_eq!(error.exit_code(), 5);
    }

    #[test]
    fn a_non_elf_file_is_a_contract_error() {
        let scratch = Scratch::new("non-elf");
        let path = scratch.file("pkg.hap", b"PK\x03\x04not-an-elf");
        let error = elf_sign_data(&path).expect_err("non-ELF must fail");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.ELF");
        assert!(error.to_string().contains("not an ELF image"), "{error}");
    }

    #[test]
    fn a_missing_file_is_an_input_error() {
        let scratch = Scratch::new("missing");
        let error = elf_sign_data(&scratch.path.join("absent.so")).expect_err("missing file");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.INPUT");
        assert_eq!(error.exit_code(), 2);
    }
}

#[cfg(test)]
mod tail_tests {
    use super::*;

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let base = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("target"));
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = base
                .join("cli-analyze-tests")
                .join(format!("{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&path).expect("scratch directory");
            Self { path }
        }

        fn file(&self, name: &str, body: &[u8]) -> PathBuf {
            let path = self.path.join(name);
            std::fs::write(&path, body).expect("fixture");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/rpcid")
            .join(name)
    }

    #[test]
    fn syscap_encode_writes_the_stored_image() {
        let scratch = Scratch::new("syscap-encode");
        let out = scratch.path.join("rpcid.sc");
        let source = fixture("rpcid.json");
        syscap_run(source.to_str().unwrap(), "encode", None, Some(&out))
            .expect("encode the fixture json");
        let got = std::fs::read(&out).expect("read the written image");
        let want = std::fs::read(fixture("rpcid.sc")).expect("read the stored image");
        assert_eq!(
            got, want,
            "the encoded image must equal the stored SDK output"
        );
    }

    #[test]
    fn syscap_compare_without_a_second_image_is_a_contract_error() {
        let scratch = Scratch::new("syscap-compare");
        let image = scratch.file("pcid.sc", b"not-an-image");
        let error = syscap_run(image.to_str().unwrap(), "compare", None, None)
            .expect_err("compare needs --compare-with");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.SYSCAP");
        assert_eq!(error.exit_code(), 5);
        assert!(error.to_string().contains("--compare-with"), "{error}");
    }

    #[test]
    fn an_unknown_syscap_operation_is_a_contract_error() {
        let scratch = Scratch::new("syscap-bogus");
        let image = scratch.file("pcid.sc", b"not-an-image");
        let error = syscap_run(image.to_str().unwrap(), "frobnicate", None, None)
            .expect_err("unknown operation");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.SYSCAP");
        assert!(
            error
                .to_string()
                .contains("expected decode, encode or compare"),
            "{error}"
        );
    }

    #[test]
    fn rawheap_refuses_a_foreign_file() {
        let scratch = Scratch::new("rawheap-foreign");
        let path = scratch.file("junk.rawheap", b"PK\x03\x04not-a-rawheap");
        let error = rawheap_run(path.to_str().unwrap(), None).expect_err("a zip is not a rawheap");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.RAWHEAP");
        assert_eq!(error.exit_code(), 5);
    }

    #[test]
    fn idl_reports_a_syntax_error_with_its_position() {
        let scratch = Scratch::new("idl-broken");
        let path = scratch.file("broken.idl", b"interface Broken { void m( }");
        let error = idl_run(path.to_str().unwrap(), None).expect_err("broken idl");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.IDL");
        let text = error.to_string();
        assert!(text.contains("broken.idl"), "{text}");
        assert!(text.contains(":1:"), "{text}");
    }

    #[test]
    fn taihe_reports_an_unsupported_item() {
        let scratch = Scratch::new("taihe-broken");
        let path = scratch.file("broken.taihe", b"let x: i32;");
        let error = taihe_run(path.to_str().unwrap(), None).expect_err("broken taihe");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.TAIHE");
        assert!(
            error.to_string().contains("unsupported taihe item"),
            "{error}"
        );
    }
}
