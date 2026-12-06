//! The three checks, one fixture at a time: the assertion logic itself, kept out of the
//! `#[test]` bodies so a failing test reads as "which check" rather than "which loop".

use super::corpus::Case;
use super::record::Rec;
use super::render::{render, span_text};
use super::report::Divergence;

// ---------------------------------------------------------------------------
// The three checks, one fixture at a time
// ---------------------------------------------------------------------------

/// Group 1 for one case: every span violation, rendered.
pub(super) fn span_violations(case: &Case) -> Vec<Divergence> {
    case.aim
        .bad
        .iter()
        .map(|bad| Divergence {
            fixture: case.fixture.clone(),
            file: case.file.clone(),
            what: format!(
                "{} at bytes {}..{} ({}): {}",
                bad.kind, bad.span.0, bad.span.1, bad.path, bad.what
            ),
        })
        .collect()
}

/// Group 2 for one case: the first divergent record, if the two sequences differ.
pub(super) fn conservation_divergence(case: &Case) -> Option<Divergence> {
    let aim: Vec<&Rec> = case.aim.counted().collect();
    let src: Vec<&Rec> = case.src.counted().collect();

    let first = (0..aim.len().min(src.len()))
        .find(|&index| aim[index].path != src[index].path || aim[index].kind != src[index].kind);
    let what = match first {
        None if aim.len() == src.len() => return None,
        None => format!(
            "first {common} records agree, then AIM ends\n  aim {aim_len} record(s) / oxc \
             {src_len} record(s); last common: {last}",
            common = aim.len(),
            aim_len = aim.len(),
            src_len = src.len(),
            last = render(&aim[aim.len() - 1].path),
        ),
        Some(index) => {
            let aim_rec = aim.get(index);
            let src_rec = src.get(index);
            format!(
                "first divergence at record #{index} (aim {aim_len} / oxc {src_len})\n\
                 \x20   aim: {aim_path} ({aim_kind}) at bytes {aim_span}\n\
                 \x20   oxc: {src_path} ({src_kind}) at bytes {src_span}\n\
                 \x20   both up to: {prefix}",
                aim_len = aim.len(),
                src_len = src.len(),
                aim_path = aim_rec.map_or("<missing>".to_string(), |rec| render(&rec.path)),
                aim_kind = aim_rec.map_or("<missing>", |rec| rec.kind),
                aim_span = aim_rec.map_or("<missing>".to_string(), |rec| span_text(rec.span)),
                src_path = src_rec.map_or("<missing>".to_string(), |rec| render(&rec.path)),
                src_kind = src_rec.map_or("<missing>", |rec| rec.kind),
                src_span = src_rec.map_or("<missing>".to_string(), |rec| span_text(rec.span)),
                prefix = match index {
                    0 => "Program".to_string(),
                    _ => render(&aim[index - 1].path),
                },
            )
        }
    };
    Some(Divergence {
        fixture: case.fixture.clone(),
        file: case.file.clone(),
        what,
    })
}

/// Group 3 for one case: every value divergence, stopping at the first family divergence
/// (that one is group 2's finding, and naming it twice would bury the report that can be
/// acted on).
pub(super) fn value_divergences(case: &Case) -> Vec<Divergence> {
    // `counted()`, not `recs`: it is the same filtered sequence group 2 walks, so the two
    // groups judge the same records (S9-DESIGN.md section 3.2). With `COUNT_TYPE_NODES` on
    // that sequence now carries the `Type` leaves -- one per spelling, on both sides -- and
    // their key is the type's own text, which is what catches a spelling a producer dropped
    // (the S9-3 defect: 8 fixtures went red in the oracle and green here until task-239).
    let aim: Vec<&Rec> = case.aim.counted().collect();
    let src: Vec<&Rec> = case.src.counted().collect();
    for index in 0..aim.len().min(src.len()) {
        let (aim_rec, src_rec) = (&aim[index], &src[index]);
        if aim_rec.path != src_rec.path || aim_rec.kind != src_rec.kind {
            return Vec::new();
        }
        if aim_rec.key == src_rec.key {
            continue;
        }
        return vec![Divergence {
            fixture: case.fixture.clone(),
            file: case.file.clone(),
            what: format!(
                "record #{index} {path} ({kind})\n    aim: {aim_key:?}\n    oxc: {src_key:?}",
                path = render(&aim_rec.path),
                kind = aim_rec.kind,
                aim_key = aim_rec.key.as_deref(),
                src_key = src_rec.key.as_deref(),
            ),
        }];
    }
    Vec::new()
}

/// Every record on both sides that carries a value, so "compared value(s)" is a real count.
pub(super) fn compared_values(case: &Case) -> usize {
    // The same filtered sequence [`value_divergences`] walks, so "compared value(s)" counts
    // exactly the records that were compared (S9-DESIGN.md section 3.2).
    let aim = case.aim.counted().filter(|rec| rec.key.is_some()).count();
    let src = case.src.counted().filter(|rec| rec.key.is_some()).count();
    aim.min(src)
}

#[cfg(test)]
mod tests {
    use super::super::corpus::case_of;
    use super::*;

    fn case(source: &str) -> Case {
        case_of("s9-0", "s9-0.ts", source).expect("the shape parses")
    }

    /// The projection group's whole purpose: a fact that drifted is a group-3 divergence.
    #[test]
    fn a_drifted_projection_is_a_group_three_divergence() {
        let mut case = case("let a = 1;\nclass C { x: Foo.Bar = 1; }\n");
        let record = case
            .aim
            .recs
            .iter_mut()
            .find(|rec| rec.kind == "TypeFacts")
            .expect("the AIM walk emits the projection record");
        record.key = Some(String::from("<drifted>"));
        assert!(!value_divergences(&case).is_empty());
    }

    /// Both sides emit the record at the same slots with the same expected key.
    #[test]
    fn the_projection_group_pairs_on_both_sides() {
        let case = case(
            "let a: Foo.Bar;\nfunction f(p: number): string { return \"\"; }\n\
             class C { x: Array<A.B>; m(): void {} }\n",
        );
        let aim: Vec<String> = case
            .aim
            .counted()
            .filter(|rec| rec.kind == "TypeFacts")
            .map(|rec| rec.key.clone().unwrap_or_default())
            .collect();
        let src: Vec<String> = case
            .src
            .counted()
            .filter(|rec| rec.kind == "TypeFacts")
            .map(|rec| rec.key.clone().unwrap_or_default())
            .collect();
        assert!(!aim.is_empty(), "the AIM walk emits the projection records");
        assert_eq!(aim, src, "same records, same order, same key");
        assert!(
            conservation_divergence(&case).is_none(),
            "group 2 counts the projection records on both sides"
        );
        assert!(value_divergences(&case).is_empty());
    }
}
