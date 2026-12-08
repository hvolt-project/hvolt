//! The UI-component AST detectors: the component tree (`child_count`, `nested_component`,
//! `attribute`, `restricted_children`, `static_local_builder`), the decorator combinations
//! (`member_multi_decorator`, `declaration_decorator`, `track_trace`), the event and object
//! link channels (`dollar_event`, `object_link`) and `@Extend` target resolution.
//!
//! Same contract as the parent: `source: &str` and/or `&Program` in, byte offsets out.

// Only the gated `oxc` reference-arm detectors name the parent scope; the live
// `extend_target_violations` below needs nothing from it.

/// An `@Extend(<component>)` whose target no component answers leaves its body as written, and the
/// parser then trips over the attribute chain: `Declaration or statement expected.` at the `.` and
/// `Cannot find name '<member>'.` at the member (measured 2:3 and 2:4 of
/// `fixtures/ui-extend-target`).
pub(in crate::build::stage::ets_checker) fn extend_target_violations(
    source: &str,
    components: &std::collections::HashSet<String>,
) -> Vec<(usize, &'static str, String)> {
    // No component list means no SDK was read: claiming a target is unknown would then be a guess.
    if components.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(usize, &'static str, String)> = Vec::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("@Extend(") {
        let start = from + at;
        let rest = &source[start + "@Extend(".len()..];
        let Some(close) = rest.find(')') else {
            break;
        };
        let target = rest[..close].trim();
        from = start + "@Extend(".len();
        // 参数个数不对由 10905108 判，这里不再补 target 的 WARN。
        if target.is_empty() || target.contains(',') {
            continue;
        }
        if components.contains(target) {
            continue;
        }
        // The decorator itself is refused, at its name (`'Nope' parameter cannot be passed in the
        // '@Extend' decorator.`, 1:2).
        found.push((
            start + 1,
            "WARN",
            format!("'{target}' parameter cannot be passed in the '@Extend' decorator."),
        ));
        // The declaration's body: from the first `{` after `function`, to its matching `}`.
        let after = &rest[close + 1..];
        let Some(body_start) = after.find('{') else {
            continue;
        };
        let body_at = start + "@Extend(".len() + close + 1 + body_start;
        let mut depth = 0usize;
        let mut body_end = None;
        for (offset, byte) in source[body_at..].bytes().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        body_end = Some(body_at + offset);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(body_end) = body_end else {
            continue;
        };
        let body = &source[body_at + 1..body_end];
        let base = body_at + 1;
        let mut cursor = 0usize;
        for line in body.split_inclusive('\n') {
            let trimmed = line.trim_start();
            if let Some(chain) = trimmed.strip_prefix('.') {
                let member: String = chain
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                let dot_at = base + cursor + (line.len() - trimmed.len());
                found.push((
                    dot_at,
                    "ERROR",
                    "Declaration or statement expected.".to_string(),
                ));
                if !member.is_empty() {
                    found.push((dot_at + 1, "ERROR", format!("Cannot find name '{member}'.")));
                    found.push((
                        dot_at + 1,
                        "WARN",
                        "Only UI component syntax can be written here.".to_string(),
                    ));
                }
            }
            cursor += line.len();
        }
    }
    found.sort_unstable();
    found
}
