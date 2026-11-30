//! Route transpiled TypeScript through AIM.
//!
//! AIM sits between the front end (`ets_transpile`) and the byte code compiler (`es2abc`).
//! This module is the bridge: it lowers a transpiled file into AIM nodes and prints them
//! back out, so every real build exercises the intermediate layer instead of only the
//! fixture round-trip gate.
//!
//! `HVOLT_AIM=1` turns it on. A file AIM cannot handle yet falls back to the transpiled
//! text and says so on stderr, so completing the intermediate layer never breaks a build.

use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;

/// How the bridge is set to behave for this build.
///
/// Default is `check`: the build routes every file through AIM and reports any file whose
/// round-trip is not byte-identical. `HVOLT_AIM=trace` adds a per-file line, `HVOLT_AIM=off`
/// bypasses the layer, and `HVOLT_AIM=1` routes without reporting.
fn mode() -> Option<String> {
    match std::env::var("HVOLT_AIM") {
        Ok(value) if value == "off" || value == "0" => None,
        Ok(value) => Some(value),
        Err(_) => Some("check".to_string()),
    }
}

/// Lower `source` into AIM and print it back.
///
/// Input and output are both the TypeScript `es2abc` consumes, so the result can replace the
/// transpiled text directly. The printer is `ets_output::print_program` — the one place
/// output formatting is defined — which also means a difference here is a difference in the
/// nodes, not in how they are spelled.
pub(crate) fn roundtrip(source: &str) -> Result<String, String> {
    let alloc = Allocator::default();
    let parsed = Parser::new(&alloc, source, SourceType::ts()).parse();
    if parsed.panicked || !parsed.errors.is_empty() {
        return Err(format!("parse: {:?}", parsed.errors));
    }

    let ctx = crate::aim::frontend::LowerCtx::new(source);
    let file = crate::aim::frontend::lower_program(&ctx, &parsed.program);

    let printed_alloc = Allocator::default();
    let printed = crate::aim::backend::print_program(&printed_alloc, &file);
    Ok(crate::build::lower::ets_output::print_program(
        &printed, source,
    ))
}

/// Take `source` through AIM when the bridge is enabled.
pub(crate) fn through_aim(source: String) -> String {
    let Some(mode) = mode() else {
        return source;
    };
    // Lowering an unimplemented node calls `todo!()`, which would take the build down over the
    // intermediate layer. Contain it: the transpiled text is always good enough to compile.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| roundtrip(&source)));
    let result = match result {
        Ok(result) => result,
        Err(_) => Err("unsupported node".to_string()),
    };
    match result {
        Ok(printed) => {
            match mode.as_str() {
                "trace" => eprintln!("AIM: {} -> {} bytes", source.len(), printed.len()),
                // The build doubles as the gate: a file the fixture corpus never showed would
                // otherwise round-trip silently in production. Reports, does not fail.
                "check" => {
                    if printed != source {
                        let first = source
                            .lines()
                            .zip(printed.lines())
                            .find(|(a, b)| a != b);
                        match first {
                            Some((want, got)) => {
                                eprintln!("AIM: round-trip differs\n  want {want:?}\n  got  {got:?}")
                            }
                            None => eprintln!(
                                "AIM: round-trip differs (length {} -> {})",
                                source.len(),
                                printed.len()
                            ),
                        }
                    }
                }
                _ => {}
            }
            printed
        }
        Err(error) => {
            eprintln!("AIM: kept the transpiled text ({error})");
            source
        }
    }
}
