//! The AIM round-trip gate: a source file, lowered to AIM and printed back, must produce
//! the same program.
//!
//! **What changed, and why.** Until AIM stopped carrying source types this was a byte-for-byte
//! comparison of printed text: `before` came from `print_for_comparison` over the oxc AST,
//! `after` from `backend::print_program` over the AIM round trip. Deleting the type nodes broke
//! that comparison at its root — `before` keeps its annotations and `after` cannot have them —
//! so the criterion is now **structural**, and it lives in one place: `aim::gate`'s three
//! groups (span completeness / node conservation / value fidelity, `PIPELINE.md` §3.5). This
//! test delegates to them rather than re-implementing a second, drifting rule.
//!
//! The corpus is unchanged: the same `.ts` files under `fixtures/`, walked by the same code
//! (`aim::gate::corpus`), so nothing the old gate covered went out of scope.
//!
//! **Input scope.** `.ets` files carry ArkTS syntax (`struct`, `@Builder`, decorators) that
//! `oxc_parser` cannot parse, so they cannot be the input here — AIM's `ets2aim` sits
//! *after* `ets_transpile`, whose output is TypeScript. This gate therefore runs on the
//! `.ts` corpus under `fixtures/`.

#![cfg(test)]

#[test]
fn aim_roundtrip_ts_corpus() {
    // The three structural groups, which are the criterion now. A failure names the fixture,
    // the file and the first divergent node path — the same shape the text comparison used to
    // report, so this stays actionable.
    let (checked, skipped, failures) = crate::aim::gate::corpus_failures();

    println!(
        "checked {checked} .ts file(s) ({skipped} skipped as unparseable); criterion: the three \
         structural groups of aim::gate"
    );
    println!("{} file(s) diverge", failures.len());
    for failure in failures.iter().take(20) {
        println!("\n--- {failure}");
    }

    assert!(checked > 0, "no .ts file was checked");
    assert!(
        failures.is_empty(),
        "{} fixture(s) do not round-trip structurally through AIM",
        failures.len()
    );
}
