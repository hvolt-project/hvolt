//! How a failure is reported: one line per failing fixture (the complete list), then the
//! full first-divergence block for the first few.

use std::collections::BTreeSet;

use super::exemptions::TEXT_CARRIED;
use super::BYPASS_ENV;

/// The `HVOLT_AIM_GATE=off` report: one line, then return without asserting anything.
pub(super) fn bypassed_report(test: &str) {
    println!(
        "{test}: skipped, {BYPASS_ENV}=off bypasses the AIM structural gate \
         (same switch style as HVOLT_AIM=off)"
    );
}

/// What is deliberately not compared, printed with every report so a reader of a failure
/// has the contract in view.
pub(super) fn exemption_notes() -> String {
    let mut out = String::new();
    out.push_str("\nnot compared by design (AIM keeps text, not nodes):\n");
    for (what, why) in TEXT_CARRIED {
        out.push_str(&format!("  - {what}\n    {why}\n"));
    }
    out
}

pub(super) struct Divergence {
    pub(super) fixture: String,
    pub(super) file: String,
    pub(super) what: String,
}

/// Print one line per failing fixture, then the detail block for the first few.
///
/// One line per fixture is the complete list; the detail block keeps a 1381-file run's output
/// readable while still naming the path, which is what a maintainer needs to act on.
pub(super) fn report(detail_limit: usize, divergences: &[Divergence]) {
    let mut seen = BTreeSet::new();
    let mut unique: Vec<&Divergence> = Vec::new();
    for divergence in divergences {
        if seen.insert(divergence.fixture.clone()) {
            unique.push(divergence);
        }
    }
    println!(
        "{} failing fixture(s) ({} divergence(s)); one line per fixture:",
        unique.len(),
        divergences.len()
    );
    for divergence in &unique {
        println!("  {}: {}", divergence.fixture, divergence.what);
    }
    if unique.len() > detail_limit {
        println!("\nfirst {detail_limit} in full:");
    }
    for divergence in unique.iter().take(detail_limit) {
        println!(
            "\n--- {}\n  {}\n{}",
            divergence.fixture, divergence.file, divergence.what
        );
    }
}
