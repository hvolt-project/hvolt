//! `filecheck`: the assertion half of LLVM's `FileCheck`, in process (NAT-03).
//!
//! `FileCheck` is the lit-style checker the reference LLVM toolchain ships: a check file names
//! patterns (`CHECK:`, `CHECK-NEXT:`, `CHECK-SAME:`, `CHECK-DAG:`, `CHECK-NOT:`, `CHECK-LABEL:`,
//! `CHECK-EMPTY:`) and the tool verifies them, in order, against one input text. This module
//! implements the checker itself; nothing here executes the SDK's `FileCheck`.
//!
//! Pattern language (the subset the directives above need):
//!   * literal text is matched verbatim, with runs of spaces/tabs folded to `[ \t]+` (the
//!     reference canonicalises whitespace the same way);
//!   * `{{ regex }}` is a regular expression;
//!   * `[[VAR:regex]]` defines `VAR` from a regular expression, `[[VAR]]` re-matches the text
//!     `VAR` already captured.
//!
//! Semantics: a `CHECK` searches forward from the end of the previous match; `CHECK-NEXT`
//! requires the next line; `CHECK-SAME` requires the same line after the previous match;
//! `CHECK-NOT` forbids a pattern between the surrounding positive checks; consecutive
//! `CHECK-DAG` directives match in any order without overlapping; `CHECK-LABEL` is a `CHECK`
//! that starts a new region; `CHECK-EMPTY` requires an empty (or blank) line.

use std::collections::BTreeMap;
use std::fmt;

use regex_lite::Regex;

/// One check-file line that carries a directive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `CHECK:` — search forward.
    Check,
    /// `CHECK-NEXT:` — the following line.
    Next,
    /// `CHECK-SAME:` — the same line, after the previous match.
    Same,
    /// `CHECK-DAG:` — unordered group.
    Dag,
    /// `CHECK-NOT:` — forbidden between the surrounding positive checks.
    Not,
    /// `CHECK-LABEL:` — a region label; same matching rule as `CHECK`.
    Label,
    /// `CHECK-EMPTY:` — an empty line.
    Empty,
}

impl Kind {
    pub(crate) fn token(self) -> &'static str {
        match self {
            Kind::Check => "CHECK",
            Kind::Next => "CHECK-NEXT",
            Kind::Same => "CHECK-SAME",
            Kind::Dag => "CHECK-DAG",
            Kind::Not => "CHECK-NOT",
            Kind::Label => "CHECK-LABEL",
            Kind::Empty => "CHECK-EMPTY",
        }
    }
}

/// One directive as written in the check file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Directive {
    pub(crate) kind: Kind,
    pub(crate) pattern: String,
    /// 1-based line in the check file.
    pub(crate) line: usize,
}

/// What a passing run covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Summary {
    /// Positive patterns that matched (`CHECK*` except `CHECK-NOT`).
    pub(crate) matched: usize,
    /// Directives parsed from the check file.
    pub(crate) directives: usize,
    /// Lines of input the checks looked at.
    pub(crate) input_lines: usize,
}

/// Why a run failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifyError {
    pub(crate) kind: Kind,
    pub(crate) pattern: String,
    /// 1-based line of the failing directive in the check file.
    pub(crate) check_line: usize,
    /// 1-based line of the input where the scan stopped, when there is one.
    pub(crate) input_line: Option<usize>,
    pub(crate) message: String,
}

impl VerifyError {
    /// The reference tool's one-line form: `error: CHECK: <message>`.
    pub(crate) fn render(&self) -> String {
        let mut text = format!("error: {}: {}", self.kind.token(), self.message);
        if let Some(line) = self.input_line {
            text.push_str(&format!("\n  scanned to input line {line}"));
        }
        text.push_str(&format!(
            "\n  check file line {}: {}: {}",
            self.check_line,
            self.kind.token(),
            self.pattern
        ));
        text
    }
}

impl fmt::Display for VerifyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.render())
    }
}

/// A place in the input: line index plus byte offset inside that line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Position {
    line: usize,
    offset: usize,
}

/// A positive match: where it started and where it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Match {
    start: Position,
    end: Position,
}

/// The `[[VAR]]` values one match captured: `(variable, matched text)`, in capture order.
type Captures = Vec<(String, String)>;

/// One match plus the `[[VAR]]` values it captured.
type CapturedMatch = (Match, Captures);

/// A `CHECK-DAG` candidate: the member's index in its group, its match and its captures.
type DagCandidate = (usize, Match, Captures);

/// One compiled pattern.
#[derive(Debug)]
struct Compiled {
    /// Anchored at the start of the searched slice.
    regex: Regex,
    /// `(capture group, variable)` for `[[VAR]]` references (must equal the stored text).
    references: Vec<(String, String)>,
    /// `(capture group, variable)` for `[[VAR:regex]]` definitions.
    definitions: Vec<(String, String)>,
}

/// Parse the directives out of a check file. Lines without a known directive are comments.
pub(crate) fn parse(check: &str) -> Vec<Directive> {
    const TOKENS: &[(&str, Kind)] = &[
        ("CHECK-NEXT:", Kind::Next),
        ("CHECK-SAME:", Kind::Same),
        ("CHECK-DAG:", Kind::Dag),
        ("CHECK-NOT:", Kind::Not),
        ("CHECK-LABEL:", Kind::Label),
        ("CHECK-EMPTY:", Kind::Empty),
        ("CHECK:", Kind::Check),
    ];
    let mut directives = Vec::new();
    for (index, raw) in check.lines().enumerate() {
        let line = raw.trim_end();
        for (token, kind) in TOKENS {
            if let Some(rest) = line.strip_prefix(token) {
                let pattern = rest.strip_prefix(' ').unwrap_or(rest);
                directives.push(Directive {
                    kind: *kind,
                    pattern: pattern.to_string(),
                    line: index + 1,
                });
                break;
            }
        }
    }
    directives
}

/// Compile one pattern: literal text (whitespace folded), `{{regex}}` blocks and `[[VAR]]`
/// references/definitions.
fn compile(pattern: &str) -> Result<Compiled, String> {
    let pattern = pattern.trim();
    let mut body = String::new();
    let mut references = Vec::new();
    let mut definitions = Vec::new();
    let bytes = pattern.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index..].starts_with(b"{{") {
            let Some(close) = find_close(pattern, index + 2, "}}") else {
                return Err(format!("`{{{{` without `}}}}` in pattern `{pattern}`"));
            };
            let inner = &pattern[index + 2..close];
            if inner.is_empty() {
                return Err(format!("empty `{{{{}}}}` in pattern `{pattern}`"));
            }
            body.push_str("(?:");
            body.push_str(inner);
            body.push(')');
            index = close + 2;
            continue;
        }
        if bytes[index..].starts_with(b"[[") {
            let Some(close) = find_close(pattern, index + 2, "]]") else {
                return Err(format!("`[[` without `]]` in pattern `{pattern}`"));
            };
            let inner = &pattern[index + 2..close];
            match inner.split_once(':') {
                Some((name, regex)) => {
                    if name.is_empty() || regex.is_empty() {
                        return Err(format!("empty `[[...]]` block in pattern `{pattern}`"));
                    }
                    let group = format!("d{}", definitions.len());
                    body.push_str(&format!("(?P<{group}>{regex})"));
                    definitions.push((group, name.to_string()));
                }
                None => {
                    if inner.is_empty() {
                        return Err(format!("empty `[[...]]` reference in pattern `{pattern}`"));
                    }
                    let group = format!("r{}", references.len());
                    // Greedy with backtracking: the captured text is compared against the
                    // stored value, so a wrong length simply fails this position.
                    body.push_str(&format!("(?P<{group}>.+)"));
                    references.push((group, inner.to_string()));
                }
            }
            index = close + 2;
            continue;
        }
        // Literal text: fold a whitespace run and keep everything else escaped.
        let character = pattern[index..].chars().next().expect("character");
        if character == ' ' || character == '\t' {
            while index < bytes.len() && (bytes[index] == b' ' || bytes[index] == b'\t') {
                index += 1;
            }
            body.push_str("[ \\t]+");
            continue;
        }
        body.push_str(&regex_lite::escape(&character.to_string()));
        index += character.len_utf8();
    }
    let regex = Regex::new(&format!("^(?:{body})"))
        .map_err(|error| format!("pattern `{pattern}` is not a regex: {error}"))?;
    Ok(Compiled {
        regex,
        references,
        definitions,
    })
}

fn find_close(pattern: &str, from: usize, needle: &str) -> Option<usize> {
    pattern[from..].find(needle).map(|at| from + at)
}

impl Compiled {
    /// Try to match at `offset` of `line`. On success the captured definitions are returned.
    fn match_at(
        &self,
        line: &str,
        offset: usize,
        variables: &BTreeMap<String, String>,
    ) -> Option<(usize, Vec<(String, String)>)> {
        let captures = self.regex.captures(&line[offset..])?;
        let whole = captures.get(0)?;
        if whole.start() != 0 {
            return None;
        }
        for (group, variable) in &self.references {
            let captured = captures.name(group)?.as_str();
            match variables.get(variable) {
                Some(value) if value == captured => {}
                _ => return None,
            }
        }
        let mut defined = Vec::new();
        for (group, variable) in &self.definitions {
            let captured = captures.name(group)?.as_str().to_string();
            defined.push((variable.clone(), captured));
        }
        Some((offset + whole.end(), defined))
    }
}

/// Find the first match at or after `from`.
fn find_forward(
    lines: &[&str],
    from: Position,
    compiled: &Compiled,
    variables: &BTreeMap<String, String>,
) -> Option<CapturedMatch> {
    for (line_index, &text) in lines.iter().enumerate().skip(from.line) {
        let first = if line_index == from.line {
            from.offset.min(text.len())
        } else {
            0
        };
        let mut offset = first;
        while offset <= text.len() {
            if !text.is_char_boundary(offset) {
                offset += 1;
                continue;
            }
            if let Some((end, defined)) = compiled.match_at(text, offset, variables) {
                return Some((
                    Match {
                        start: Position {
                            line: line_index,
                            offset,
                        },
                        end: Position {
                            line: line_index,
                            offset: end,
                        },
                    },
                    defined,
                ));
            }
            if offset == text.len() {
                break;
            }
            offset += 1;
        }
    }
    None
}

/// Find the first match on exactly `line`, at or after `offset`.
fn find_on_line(
    lines: &[&str],
    line: usize,
    offset: usize,
    compiled: &Compiled,
    variables: &BTreeMap<String, String>,
) -> Option<CapturedMatch> {
    let text = *lines.get(line)?;
    let mut cursor = offset.min(text.len());
    while cursor <= text.len() {
        if !text.is_char_boundary(cursor) {
            cursor += 1;
            continue;
        }
        if let Some((end, defined)) = compiled.match_at(text, cursor, variables) {
            return Some((
                Match {
                    start: Position {
                        line,
                        offset: cursor,
                    },
                    end: Position { line, offset: end },
                },
                defined,
            ));
        }
        if cursor == text.len() {
            break;
        }
        cursor += 1;
    }
    None
}

/// Does `compiled` match anywhere in `[from, until)`?
fn matches_between(
    lines: &[&str],
    from: Position,
    until: Position,
    compiled: &Compiled,
    variables: &BTreeMap<String, String>,
) -> Option<Match> {
    for (line_index, &text) in lines.iter().enumerate().skip(from.line) {
        let line_start = Position {
            line: line_index,
            offset: 0,
        };
        if line_start > until {
            break;
        }
        let first = if line_index == from.line {
            from.offset.min(text.len())
        } else {
            0
        };
        let mut offset = first;
        while offset <= text.len() {
            if line_index == until.line && offset >= until.offset {
                break;
            }
            if !text.is_char_boundary(offset) {
                offset += 1;
                continue;
            }
            if let Some((end, _)) = compiled.match_at(text, offset, variables) {
                return Some(Match {
                    start: Position {
                        line: line_index,
                        offset,
                    },
                    end: Position {
                        line: line_index,
                        offset: end,
                    },
                });
            }
            if offset == text.len() {
                break;
            }
            offset += 1;
        }
        if line_index == until.line {
            break;
        }
    }
    None
}

/// The end of the input, used as the exclusive bound of a trailing `CHECK-NOT`.
fn end_of(lines: &[&str]) -> Position {
    match lines.len() {
        0 => Position { line: 0, offset: 0 },
        count => Position {
            line: count - 1,
            offset: lines[count - 1].len(),
        },
    }
}

/// Verify `check` against `input` the way `FileCheck` would: `Ok` when every directive holds.
pub(crate) fn verify(check: &str, input: &str) -> Result<Summary, VerifyError> {
    let directives = parse(check);
    if directives.is_empty() {
        return Err(VerifyError {
            kind: Kind::Check,
            pattern: String::new(),
            check_line: 0,
            input_line: None,
            message: "no check strings found with prefix 'CHECK:'".to_string(),
        });
    }
    let lines: Vec<&str> = input.lines().collect();
    let mut variables: BTreeMap<String, String> = BTreeMap::new();
    let mut cursor = Position { line: 0, offset: 0 };
    let mut last: Option<Position> = None;
    let mut pending_not: Vec<(Compiled, Directive, Position)> = Vec::new();
    let mut matched = 0;
    let mut index = 0;
    while index < directives.len() {
        let directive = directives[index].clone();
        match directive.kind {
            Kind::Not => {
                let compiled = compile(&directive.pattern).map_err(|message| VerifyError {
                    kind: directive.kind,
                    pattern: directive.pattern.clone(),
                    check_line: directive.line,
                    input_line: None,
                    message,
                })?;
                pending_not.push((compiled, directive, cursor));
                index += 1;
            }
            Kind::Dag => {
                let start = index;
                while index < directives.len() && directives[index].kind == Kind::Dag {
                    index += 1;
                }
                let group = &directives[start..index];
                let mut remaining: Vec<usize> = (0..group.len()).collect();
                let mut frontier = cursor;
                while !remaining.is_empty() {
                    let mut best: Option<DagCandidate> = None;
                    for &member in &remaining {
                        let compiled =
                            compile(&group[member].pattern).map_err(|message| VerifyError {
                                kind: group[member].kind,
                                pattern: group[member].pattern.clone(),
                                check_line: group[member].line,
                                input_line: None,
                                message,
                            })?;
                        if let Some((found, defined)) =
                            find_forward(&lines, frontier, &compiled, &variables)
                        {
                            let earlier = best
                                .as_ref()
                                .map(|(_, current, _)| found.start < current.start)
                                .unwrap_or(true);
                            if earlier {
                                best = Some((member, found, defined));
                            }
                        }
                    }
                    let Some((member, found, defined)) = best else {
                        let failed = &group[remaining[0]];
                        return Err(VerifyError {
                            kind: failed.kind,
                            pattern: failed.pattern.clone(),
                            check_line: failed.line,
                            input_line: Some(frontier.line + 1),
                            message: "expected string not found in input".to_string(),
                        });
                    };
                    for (variable, value) in defined {
                        variables.insert(variable, value);
                    }
                    frontier = found.end;
                    remaining.retain(|member_index| *member_index != member);
                    matched += 1;
                }
                cursor = frontier;
            }
            Kind::Empty => {
                let found = (cursor.line..lines.len()).find(|line| lines[*line].trim().is_empty());
                let Some(line) = found else {
                    return Err(VerifyError {
                        kind: directive.kind,
                        pattern: directive.pattern.clone(),
                        check_line: directive.line,
                        input_line: Some(cursor.line + 1),
                        message: "expected empty line not found in input".to_string(),
                    });
                };
                let end = Position {
                    line,
                    offset: lines[line].len(),
                };
                check_not_between(&lines, &mut pending_not, end, &variables)?;
                matched += 1;
                cursor = Position {
                    line: line + 1,
                    offset: 0,
                };
                last = Some(end);
                index += 1;
            }
            positive => {
                let compiled = compile(&directive.pattern).map_err(|message| VerifyError {
                    kind: positive,
                    pattern: directive.pattern.clone(),
                    check_line: directive.line,
                    input_line: None,
                    message,
                })?;
                let found = match positive {
                    Kind::Next => last
                        .map(|previous| previous.line + 1)
                        .and_then(|line| find_on_line(&lines, line, 0, &compiled, &variables)),
                    Kind::Same => last.and_then(|previous| {
                        find_on_line(
                            &lines,
                            previous.line,
                            previous.offset,
                            &compiled,
                            &variables,
                        )
                    }),
                    _ => find_forward(&lines, cursor, &compiled, &variables),
                };
                let Some((found, defined)) = found else {
                    let message = match positive {
                        Kind::Next => "expected string not found on the next line",
                        Kind::Same => "expected string not found on the same line",
                        _ => "expected string not found in input",
                    };
                    return Err(VerifyError {
                        kind: positive,
                        pattern: directive.pattern.clone(),
                        check_line: directive.line,
                        input_line: Some(cursor.line + 1),
                        message: message.to_string(),
                    });
                };
                check_not_between(&lines, &mut pending_not, found.start, &variables)?;
                for (variable, value) in defined {
                    variables.insert(variable, value);
                }
                matched += 1;
                last = Some(found.end);
                cursor = found.end;
                index += 1;
            }
        }
    }
    let limit = end_of(&lines);
    check_not_between(&lines, &mut pending_not, limit, &variables)?;
    Ok(Summary {
        matched,
        directives: directives.len(),
        input_lines: lines.len(),
    })
}

/// Every queued `CHECK-NOT` must stay unmatched in the region that ends at `until`.
fn check_not_between(
    lines: &[&str],
    pending: &mut Vec<(Compiled, Directive, Position)>,
    until: Position,
    variables: &BTreeMap<String, String>,
) -> Result<(), VerifyError> {
    for (compiled, directive, from) in pending.drain(..) {
        if matches_between(lines, from, until, &compiled, variables).is_some() {
            return Err(VerifyError {
                kind: Kind::Not,
                pattern: directive.pattern,
                check_line: directive.line,
                input_line: Some(from.line + 1),
                message: "excluded string found in input".to_string(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(check: &str, input: &str) -> Result<Summary, String> {
        verify(check, input).map_err(|error| error.render())
    }

    #[test]
    fn check_matches_in_order_and_reports_what_it_verified() {
        let summary =
            run("CHECK: alpha\nCHECK: beta\n", "alpha\nmiddle\nbeta\n").expect("checks hold");
        assert_eq!(summary.matched, 2);
        assert_eq!(summary.directives, 2);
        assert_eq!(summary.input_lines, 3);
    }

    #[test]
    fn check_search_is_ordered_so_a_second_pattern_cannot_go_backwards() {
        let error = run("CHECK: alpha\nCHECK: beta\n", "beta\nalpha\n").expect_err("out of order");
        assert!(
            error.contains("CHECK: expected string not found in input"),
            "{error}"
        );
    }

    #[test]
    fn check_next_requires_the_following_line_and_check_same_requires_the_same_one() {
        run("CHECK: a\nCHECK-NEXT: b\n", "a\nb\n").expect("next line");
        assert!(run("CHECK: a\nCHECK-NEXT: b\n", "a\nx\nb\n").is_err());
        run("CHECK: a\nCHECK-SAME: b\n", "a b\n").expect("same line");
        assert!(run("CHECK: a\nCHECK-SAME: b\n", "a\nb\n").is_err());
    }

    #[test]
    fn check_not_forbids_a_pattern_until_the_next_positive_check() {
        run(
            "CHECK: begin\nCHECK-NOT: forbidden\nCHECK: end\n",
            "begin\nend\n",
        )
        .expect("clean region");
        let error = run(
            "CHECK: begin\nCHECK-NOT: forbidden\nCHECK: end\n",
            "begin\nforbidden\nend\n",
        )
        .expect_err("excluded");
        assert!(
            error.contains("CHECK-NOT: excluded string found in input"),
            "{error}"
        );
    }

    #[test]
    fn check_dag_matches_its_group_in_any_order_without_overlapping() {
        let check = "CHECK-DAG: one\nCHECK-DAG: two\nCHECK: tail\n";
        run(check, "two\none\ntail\n").expect("any order");
        let error = run(check, "two\ntail\n").expect_err("missing member");
        assert!(error.contains("expected string not found"), "{error}");
        let overlap = "CHECK-DAG: aa\nCHECK-DAG: aaaa\n";
        let error = run(overlap, "aaaa\n").expect_err("cannot reuse the same text");
        assert!(error.contains("expected string not found"), "{error}");
    }

    #[test]
    fn regex_blocks_and_variables_carry_text_between_patterns() {
        run(
            "CHECK: value=[[VALUE:[0-9]+]]\nCHECK: again=[[VALUE]]\n",
            "value=42\nagain=42\n",
        )
        .expect("variable");
        // The defined value is literal text: a different number must not satisfy it.
        run("CHECK: n=[[NUM:[0-9]+]]\nCHECK: [[NUM]]\n", "n=42\n42\n")
            .expect("definition then reference");
        assert!(run("CHECK: n=[[NUM:[0-9]+]]\nCHECK: [[NUM]]\n", "n=42\n43\n",).is_err());
    }

    #[test]
    fn check_empty_finds_a_blank_line_and_label_behaves_like_check() {
        run(
            "CHECK: head\nCHECK-EMPTY:\nCHECK: after\n",
            "head\n\nafter\n",
        )
        .expect("empty line");
        run(
            "CHECK-LABEL: fn foo\nCHECK: ret\n",
            "define fn foo\n  ret\n",
        )
        .expect("label");
    }

    #[test]
    fn whitespace_in_a_pattern_is_folded_and_a_check_file_without_checks_is_refused() {
        run("CHECK: int    a\n", "int   a\n").expect("folded whitespace");
        // The reference tool refuses a check file with no directives, so this engine does too.
        let error = run("; just a comment\n", "anything\n").expect_err("no directives");
        assert!(error.contains("no check strings found"), "{error}");
    }

    #[test]
    fn a_broken_pattern_is_reported_instead_of_matching() {
        let error = run("CHECK: {{ unclosed\n", "x\n").expect_err("broken regex");
        assert!(error.contains("without"), "{error}");
    }

    /// The SDK's own `FileCheck`, the oracle for the parity list below.
    fn sdk_filecheck() -> Option<std::path::PathBuf> {
        let root = crate::sdk::manage::sdk_root()?;
        let tool = crate::sdk::manage::component_root(&root, "native").join("llvm/bin/FileCheck");
        tool.is_file().then_some(tool)
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let base = std::env::var_os("CARGO_TARGET_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("target"));
        let path = base.join(format!("filecheck-tests/{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("scratch");
        path
    }

    /// (check file, input): every verdict here is what the reference tool answers.
    const PARITY_CASES: &[(&str, &str)] = &[
        ("CHECK: alpha\nCHECK: beta\n", "alpha\nbeta\n"),
        ("CHECK: alpha\nCHECK: beta\n", "beta\nalpha\n"),
        ("CHECK: alpha\n", "no match here\n"),
        ("CHECK: a\nCHECK-NEXT: b\n", "a\nb\n"),
        ("CHECK: a\nCHECK-NEXT: b\n", "a\nx\nb\n"),
        ("CHECK: a b\n", "a   b\n"),
        ("CHECK: a\nCHECK-SAME: b\n", "a b\n"),
        ("CHECK: a\nCHECK-SAME: b\n", "a\nb\n"),
        ("CHECK: start\nCHECK-NOT: bad\nCHECK: end\n", "start\nend\n"),
        (
            "CHECK: start\nCHECK-NOT: bad\nCHECK: end\n",
            "start\nbad\nend\n",
        ),
        (
            "CHECK-DAG: one\nCHECK-DAG: two\nCHECK: tail\n",
            "two\none\ntail\n",
        ),
        (
            "CHECK-DAG: one\nCHECK-DAG: two\nCHECK: tail\n",
            "two\ntail\n",
        ),
        ("CHECK: value={{[0-9]+}}\n", "value=42\n"),
        ("CHECK: value={{[0-9]+}}\n", "value=x\n"),
        ("CHECK: n=[[NUM:[0-9]+]]\nCHECK: [[NUM]]\n", "n=42\n42\n"),
        ("CHECK: n=[[NUM:[0-9]+]]\nCHECK: [[NUM]]\n", "n=42\n43\n"),
        (
            "CHECK: head\nCHECK-EMPTY:\nCHECK: after\n",
            "head\n\nafter\n",
        ),
        (
            "CHECK-LABEL: fn foo\nCHECK: ret\n",
            "define fn foo\n  ret\n",
        ),
        ("CHECK: int    a\n", "int a\n"),
        ("; only comments\n", "anything\n"),
        ("CHECK: a\nCHECK-NOT: z\n", "a\nz\n"),
        ("CHECK: a\nCHECK-NOT: z\n", "a\nb\n"),
        ("CHECK: a\nCHECK-DAG: x\nCHECK-DAG: y\n", "a\ny\nx\n"),
    ];

    #[test]
    fn verdicts_agree_with_the_sdk_filecheck_on_the_parity_list() {
        let Some(tool) = sdk_filecheck() else {
            return;
        };
        let root = scratch("parity");
        let mut disagreements = Vec::new();
        for (index, (check, input)) in PARITY_CASES.iter().enumerate() {
            let check_file = root.join(format!("case{index}.check"));
            let input_file = root.join(format!("case{index}.input"));
            std::fs::write(&check_file, check).expect("check file");
            std::fs::write(&input_file, input).expect("input file");
            let reference = std::process::Command::new(&tool)
                .arg(&check_file)
                .arg(format!("--input-file={}", input_file.display()))
                .output()
                .expect("run reference FileCheck");
            let reference_passed = reference.status.success();
            let ours_passed = verify(check, input).is_ok();
            if reference_passed != ours_passed {
                disagreements.push(format!(
                    "case {index}: reference={} ours={} check={check:?} input={input:?} stderr={}",
                    reference_passed,
                    ours_passed,
                    String::from_utf8_lossy(&reference.stderr)
                        .lines()
                        .next()
                        .unwrap_or("")
                ));
            }
        }
        let _ = std::fs::remove_dir_all(&root);
        assert!(disagreements.is_empty(), "{disagreements:#?}");
    }

    /// The CLI projection answers every one of the 23 parity verdicts the way the engine does and
    /// keeps the payload inside its registered shape on both sides: the wiring adds no rule.
    #[test]
    fn the_cli_payload_reports_every_parity_verdict() {
        assert_eq!(
            PARITY_CASES.len(),
            23,
            "the parity list is the 23-case contract"
        );
        let shape = crate::support::shapes::shape("check.filecheck.data").expect("shape row");
        let schema = crate::support::registry_schema::render(shape);
        let root = scratch("cli-parity");
        let mut disagreements = Vec::new();
        let mut failed = 0;
        for (index, (check, input)) in PARITY_CASES.iter().enumerate() {
            let check_file = root.join(format!("case{index}.check"));
            let input_file = root.join(format!("case{index}.input"));
            std::fs::write(&check_file, check).expect("check file");
            std::fs::write(&input_file, input).expect("input file");
            let outcome = crate::cli::project::filecheck_outcome(&check_file, &input_file)
                .expect("both files read");
            let payload_passed = outcome.error.is_none();
            let engine_passed = verify(check, input).is_ok();
            if !engine_passed {
                failed += 1;
            }
            if payload_passed != engine_passed {
                disagreements.push(format!(
                    "case {index}: payload={payload_passed} engine={engine_passed}"
                ));
            }
            crate::support::registry_schema::validate(&outcome.data, &schema)
                .unwrap_or_else(|problems| panic!("case {index}: {problems:?}"));
        }
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            failed,
            10,
            "the parity list keeps its pass/fail split ({} of {})",
            failed,
            PARITY_CASES.len()
        );
        assert!(disagreements.is_empty(), "{disagreements:#?}");
    }
}
