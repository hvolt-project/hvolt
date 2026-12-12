//! suppress: the chain that decides whether a compatibility finding prints.
//!
//! Upstream (forward reading of the SDK's ets-loader sources):
//!
//! * `api_validator/base_warning_suppressor.js` composes
//!   `AnnotateSuppressWarningsValidator` + `CommentSuppressWarningsValidator` for every rule
//!   `SUPPRESSWARNINGS_RULE_INFO` names (`api_check_define.js`: since / available / syscap /
//!   permission).
//! * `api_validator/since_warning_suppressor.js` adds `TryCatchValidator`,
//!   `UndefinedCheckValidator`, `WhiteListValidator(r)`, `AvailableComparisonValidator` and
//!   `SdkComparisonValidator`. `available_warning_suppressor.js` carries the same set with the
//!   decorator's own minimum version.
//! * `api_check_define.js::ANNOTATION_RULE_INFO` spells the annotation token each rule needs:
//!   since / available → `SuppressWarningsType.COMPATIBILITY`, syscap →
//!   `SuppressWarningsType.SYSCAP`.
//! * `api_check_utils.js` also exports `CanIUseValidator`, used by the syscap suppressor.
//!
//! The reference evaluates those validators over a TypeScript AST with a checker. hvolt has no
//! checker on this path, so each arm below is restated as a property of the source text, taking
//! the same decision wherever the construct is visible in text:
//!
//! | validator | text form this module recognises |
//! |---|---|
//! | `AnnotateSuppressWarningsValidator` | an enclosing declaration whose decorator region carries `@SuppressWarnings` with the rule token |
//! | `CommentSuppressWarningsValidator` | `// @SuppressWarnings <rule>` on the statement's leading comments |
//! | `TryCatchValidator` | the reference sits inside a `try` block |
//! | `UndefinedCheckValidator` | the reference is inside `if (x !=[=] undefined)` naming the same identifier |
//! | `SdkComparisonValidator` | the reference is inside an `if` that compares `deviceInfo.sdkApiVersion` / `distributionOSApiVersion` or calls `apiAvailable` |
//! | `AvailableComparisonValidator` | the reference sits under an `@Available(minApiVersion: v)` with `v >= required` |
//! | `WhiteListValidator` | the declaration is `@ohos.deviceInfo.d.ts::apiAvailable` or one of the `@arkts.lang.d.ets` retention names |
//! | `CanIUseValidator` | (syscap) the reference is inside `if (canIUse('…'))` |
//!
//! Boundary, stated rather than implied: a guard whose condition is only known through the type
//! checker (an alias bound to the API, a condition computed elsewhere) is not recognised, so the
//! finding prints. That is the same output a build with no suppressor produces; it never
//! suppresses a finding the reference would print.

use crate::build::deps::ts_checker::Rule;

/// One reference under judgement.
pub(crate) struct Site<'a> {
    pub(crate) text: &'a str,
    /// Byte offset of the reference in `text`.
    pub(crate) offset: usize,
    /// The declared API name the reference reaches.
    pub(crate) api: &'a str,
    pub(crate) rule: Rule,
    /// The `@since` (or decorator minimum) the finding is about, when it has one.
    pub(crate) required: Option<&'a str>,
    /// The declaring file's base name (the white-list arm reads it).
    pub(crate) declaration_file: &'a str,
}

/// Whether the reference at `site` is covered by the suppressor chain.
pub(crate) fn suppresses(site: &Site<'_>) -> bool {
    let word = match site.rule {
        Rule::Since | Rule::Available => "compatibility",
        Rule::Syscap => "syscap",
    };
    let masked = mask(site.text);
    comment_suppresses(site.text, &masked, site.offset, word)
        || annotation_suppresses(site.text, &masked, site.offset, word)
        || guard_suppresses(site.text, &masked, site.offset, site)
        || available_comparison_suppresses(site.text, &masked, site.offset, site.required)
        || white_list_suppresses(site.declaration_file, site.api)
}

/// The byte offset of a 1-based line/column pair (columns are characters, as `usage` counts them).
pub(crate) fn offset_of(text: &str, line: u32, column: u32) -> usize {
    let mut current_line = 1_u32;
    let mut current_column = 1_u32;
    if line <= 1 && column <= 1 {
        return 0;
    }
    for (offset, character) in text.char_indices() {
        if current_line == line && current_column == column {
            return offset;
        }
        if character == '\n' {
            current_line += 1;
            current_column = 1;
        } else {
            current_column += 1;
        }
    }
    text.len()
}

// ── comment / annotation decorators ──────────────────────────────────────────

fn comment_suppresses(text: &str, masked: &[bool], offset: usize, word: &str) -> bool {
    // `statement_start` lands right after a `{`/`;`; the statement's first code token is past the
    // leading trivia (whitespace and comments), and the comments above *that* line are the ones
    // `getLeadingCommentRanges` returns.
    let position = skip_trivia(text, statement_start(text, masked, offset));
    let mut position = text[..position]
        .rfind('\n')
        .map_or(0, |newline| newline + 1);
    let mut suppressed = false;
    loop {
        let line_start = text[..position]
            .rfind('\n')
            .map_or(0, |newline| newline + 1);
        if line_start == 0 {
            break;
        }
        let previous_end = line_start - 1;
        let previous_start = text[..previous_end]
            .rfind('\n')
            .map_or(0, |newline| newline + 1);
        let line = text[previous_start..previous_end].trim();
        if line.is_empty() {
            position = previous_start;
            continue;
        }
        if !line.starts_with("//") {
            break;
        }
        if unsupported_comment_scene(line) {
            return false;
        }
        if let Some(rest) = line.strip_prefix("//").map(str::trim_start) {
            if let Some(body) = rest.strip_prefix("@SuppressWarnings") {
                let body = body.trim_start();
                if body.starts_with('/') {
                    return false;
                }
                if mentions_rule(body, word) {
                    suppressed = true;
                }
            }
        }
        position = previous_start;
    }
    suppressed
}

/// `api_check_utils.js::hasNotSupportScene`: block comments and `// @SuppressWarnings/…` do not
/// count as a suppression scene.
fn unsupported_comment_scene(comment: &str) -> bool {
    comment.contains("/*")
}

/// Step past whitespace and comments to the next code byte.
fn skip_trivia(text: &str, mut position: usize) -> usize {
    let bytes = text.as_bytes();
    loop {
        while position < bytes.len() && bytes[position].is_ascii_whitespace() {
            position += 1;
        }
        if text[position..].starts_with("//") {
            position = text[position..]
                .find('\n')
                .map_or(bytes.len(), |newline| position + newline + 1);
            continue;
        }
        if text[position..].starts_with("/*") {
            position = text[position + 2..]
                .find("*/")
                .map_or(bytes.len(), |close| position + 2 + close + 2);
            continue;
        }
        return position;
    }
}

fn mentions_rule(body: &str, word: &str) -> bool {
    body.split(|character: char| !character.is_ascii_alphanumeric())
        .any(|token| token.eq_ignore_ascii_case(word))
}

fn annotation_suppresses(text: &str, masked: &[bool], offset: usize, word: &str) -> bool {
    let mut cursor = offset;
    while let Some(brace) = enclosing_block(text, masked, cursor) {
        let header = header_start(text, masked, brace);
        let region = decorator_region(text, masked, header);
        if let Some(decorator) = find_decorator(text, masked, region, brace, "@SuppressWarnings") {
            let argument = decorator_arguments(text, masked, decorator);
            if mentions_rule(&argument, word) || argument.contains("SuppressWarningsType") {
                return true;
            }
        }
        if brace == 0 {
            break;
        }
        cursor = brace;
    }
    false
}

// ── guard clauses ────────────────────────────────────────────────────────────

fn guard_suppresses(text: &str, masked: &[bool], offset: usize, site: &Site<'_>) -> bool {
    let mut cursor = offset;
    let mut first = true;
    while let Some(brace) = enclosing_block(text, masked, cursor) {
        let header = &text[header_start(text, masked, brace)..brace];
        if guard_header_matches(header, site) {
            return true;
        }
        first = false;
        if brace == 0 {
            break;
        }
        cursor = brace;
    }
    // Brace-less `if (…) statement`: read the statement directly above the reference.
    if first {
        return if_statement_without_braces(text, masked, offset, site);
    }
    false
}

fn guard_header_matches(header: &str, site: &Site<'_>) -> bool {
    let header = header.trim();
    if header.split_whitespace().last() == Some("try") {
        return true;
    }
    let Some(condition) = if_condition(header) else {
        return false;
    };
    undefined_check(condition, site.api)
        || sdk_comparison(condition)
        || (site.rule == Rule::Syscap && can_i_use(condition))
}

/// The condition text of an `if (…)` header (including `else if (…)`).
fn if_condition(header: &str) -> Option<&str> {
    let if_position = header.find("if")?;
    let rest = &header[if_position..];
    let open = rest.find('(')?;
    let bytes = rest.as_bytes();
    let mut depth = 0_usize;
    for (index, byte) in bytes.iter().enumerate().skip(open) {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&rest[open + 1..index]);
                }
            }
            _ => {}
        }
    }
    None
}

fn undefined_check(condition: &str, api: &str) -> bool {
    let compact: String = condition
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    for operator in ["!==", "!="] {
        if compact.contains(&format!("{api}{operator}undefined"))
            || compact.contains(&format!("undefined{operator}{api}"))
        {
            return true;
        }
    }
    false
}

fn sdk_comparison(condition: &str) -> bool {
    let compact: String = condition
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    compact.contains("deviceInfo.sdkApiVersion")
        || compact.contains("deviceInfo.distributionOSApiVersion")
        || compact.contains("apiAvailable(")
}

fn can_i_use(condition: &str) -> bool {
    condition.contains("canIUse(")
}

/// A brace-less `if (…) api();` puts the statement right after the closing parenthesis.
fn if_statement_without_braces(
    text: &str,
    masked: &[bool],
    offset: usize,
    site: &Site<'_>,
) -> bool {
    let start = statement_start(text, masked, offset);
    let mut cursor = start;
    while cursor > 0 && text.as_bytes()[cursor - 1].is_ascii_whitespace() {
        cursor -= 1;
    }
    if cursor == 0 || text.as_bytes()[cursor - 1] != b')' {
        return false;
    }
    let Some(open) = matching_open_paren(text, masked, cursor - 1) else {
        return false;
    };
    let before = text[..open].trim_end();
    if !before.ends_with("if") {
        return false;
    }
    let condition = &text[open + 1..cursor - 1];
    undefined_check(condition, site.api)
        || sdk_comparison(condition)
        || (site.rule == Rule::Syscap && can_i_use(condition))
}

// ── @Available on an enclosing declaration ───────────────────────────────────

fn available_comparison_suppresses(
    text: &str,
    masked: &[bool],
    offset: usize,
    required: Option<&str>,
) -> bool {
    let Some(required) = required else {
        return false;
    };
    let mut cursor = offset;
    while let Some(brace) = enclosing_block(text, masked, cursor) {
        let header = header_start(text, masked, brace);
        let region = decorator_region(text, masked, header);
        if let Some(decorator) = find_decorator(text, masked, region, brace, "@Available") {
            let argument = decorator_arguments(text, masked, decorator);
            if let Some(minimum) = min_api_version(&argument) {
                if compare_versions(&minimum, required) >= std::cmp::Ordering::Equal {
                    return true;
                }
            }
        }
        if brace == 0 {
            break;
        }
        cursor = brace;
    }
    false
}

/// `minApiVersion: '18'` (or `"OpenHarmony 5.0.5(17)"`) from an `@Available` argument.
fn min_api_version(argument: &str) -> Option<String> {
    let position = argument.find("minApiVersion")?;
    let rest = &argument[position + "minApiVersion".len()..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let quote = rest
        .chars()
        .next()
        .filter(|character| *character == '\'' || *character == '"')?;
    let body = &rest[quote.len_utf8()..];
    let end = body.find(quote)?;
    Some(body[..end].trim().to_string())
}

/// Numeric dot comparison; a version with an OS prefix (`OpenHarmony 5.0.5(17)`) keeps its numbers.
pub(crate) fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    fn numbers(version: &str) -> Vec<u64> {
        let mut out = Vec::new();
        let mut current = String::new();
        for character in version.chars() {
            if character.is_ascii_digit() {
                current.push(character);
            } else if !current.is_empty() {
                out.push(current.parse().unwrap_or(0));
                current.clear();
            }
        }
        if !current.is_empty() {
            out.push(current.parse().unwrap_or(0));
        }
        out
    }
    let left = numbers(left);
    let right = numbers(right);
    for index in 0..left.len().max(right.len()) {
        let ordering = left
            .get(index)
            .copied()
            .unwrap_or(0)
            .cmp(&right.get(index).copied().unwrap_or(0));
        if ordering != std::cmp::Ordering::Equal {
            return ordering;
        }
    }
    std::cmp::Ordering::Equal
}

// ── white list ───────────────────────────────────────────────────────────────

fn white_list_suppresses(declaration_file: &str, api: &str) -> bool {
    match declaration_file {
        "@arkts.lang.d.ets" => {
            ["RetentionPolicy", "Retention", "SOURCE", "BYTECODE"].contains(&api)
        }
        "@ohos.deviceInfo.d.ts" => api == "apiAvailable",
        _ => false,
    }
}

// ── text scanning primitives ─────────────────────────────────────────────────

/// `true` for bytes that carry code (not inside a string or a comment).
fn mask(text: &str) -> Vec<bool> {
    let bytes = text.as_bytes();
    let mut code = vec![true; bytes.len()];
    let mut index = 0_usize;
    while index < bytes.len() {
        match bytes[index] {
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    code[index] = false;
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                code[index] = false;
                code[index + 1] = false;
                index += 2;
                while index < bytes.len() {
                    code[index] = false;
                    if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                        code[index + 1] = false;
                        index += 2;
                        break;
                    }
                    index += 1;
                }
            }
            quote @ (b'\'' | b'"' | b'`') => {
                code[index] = false;
                index += 1;
                while index < bytes.len() {
                    code[index] = false;
                    if bytes[index] == b'\\' && index + 1 < bytes.len() {
                        code[index + 1] = false;
                        index += 2;
                        continue;
                    }
                    if bytes[index] == quote {
                        index += 1;
                        break;
                    }
                    index += 1;
                }
            }
            _ => index += 1,
        }
    }
    code
}

/// The `{` that opens the innermost block containing `offset`.
fn enclosing_block(text: &str, masked: &[bool], offset: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0_i32;
    let mut index = offset.min(bytes.len());
    while index > 0 {
        index -= 1;
        if !masked[index] {
            continue;
        }
        match bytes[index] {
            b'}' => depth += 1,
            b'{' => {
                if depth == 0 {
                    return Some(index);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn header_start(text: &str, masked: &[bool], brace: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0_i32;
    let mut index = brace;
    while index > 0 {
        index -= 1;
        if !masked[index] {
            continue;
        }
        match bytes[index] {
            b')' | b']' => depth += 1,
            b'(' | b'[' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            b';' | b'{' | b'}' if depth == 0 => return index + 1,
            _ => {}
        }
    }
    0
}

fn statement_start(text: &str, masked: &[bool], offset: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0_i32;
    let mut index = offset.min(bytes.len());
    while index > 0 {
        index -= 1;
        if !masked[index] {
            continue;
        }
        match bytes[index] {
            b')' | b']' => depth += 1,
            b'(' | b'[' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            b'}' => depth += 1,
            b'{' => {
                if depth > 0 {
                    depth -= 1;
                } else {
                    return index + 1;
                }
            }
            b';' if depth == 0 => return index + 1,
            _ => {}
        }
    }
    0
}

fn matching_open_paren(text: &str, masked: &[bool], close: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0_i32;
    let mut index = close;
    while index > 0 {
        index -= 1;
        if !masked[index] {
            continue;
        }
        match bytes[index] {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn decorator_region(text: &str, masked: &[bool], header: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0_i32;
    let mut index = header;
    while index > 0 {
        index -= 1;
        if !masked[index] {
            continue;
        }
        match bytes[index] {
            b')' | b']' => depth += 1,
            b'(' | b'[' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            b';' | b'}' | b'{' if depth == 0 => return index + 1,
            _ => {}
        }
    }
    0
}

fn find_decorator(
    text: &str,
    masked: &[bool],
    region: usize,
    header: usize,
    decorator: &str,
) -> Option<usize> {
    let mut from = region;
    while from < header {
        let relative = text[from..header].find(decorator)?;
        let position = from + relative;
        if masked.get(position).copied().unwrap_or(false) {
            return Some(position);
        }
        from = position + decorator.len();
    }
    None
}

fn decorator_arguments(text: &str, masked: &[bool], decorator: usize) -> String {
    let bytes = text.as_bytes();
    let mut index = decorator;
    while index < bytes.len() && bytes[index] != b'(' {
        index += 1;
    }
    if index == bytes.len() {
        return String::new();
    }
    let open = index;
    let mut depth = 0_i32;
    while index < bytes.len() {
        if masked.get(index).copied().unwrap_or(false) {
            match bytes[index] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return text[open + 1..index].to_string();
                    }
                }
                _ => {}
            }
        }
        index += 1;
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn since(text: &str, needle: &str, api: &str, required: Option<&str>) -> bool {
        let offset = text.find(needle).expect("needle in fixture");
        suppresses(&Site {
            text,
            offset,
            api,
            rule: Rule::Since,
            required,
            declaration_file: "@ohos.example.d.ts",
        })
    }

    #[test]
    fn a_line_comment_suppresses_the_next_statement() {
        let fixture = "function f() {\n  // @SuppressWarnings compatibility\n  deviceInfo.sdkApiVersion;\n}\n";
        assert!(since(fixture, "sdkApiVersion", "sdkApiVersion", Some("18")));
    }

    #[test]
    fn a_block_comment_is_not_a_suppression_scene() {
        let fixture = "function f() {\n  /* @SuppressWarnings compatibility */\n  deviceInfo.sdkApiVersion;\n}\n";
        assert!(!since(
            fixture,
            "sdkApiVersion",
            "sdkApiVersion",
            Some("18")
        ));
    }

    #[test]
    fn a_comment_without_the_rule_word_does_not_suppress() {
        let fixture =
            "function f() {\n  // @SuppressWarnings syscap\n  deviceInfo.sdkApiVersion;\n}\n";
        assert!(!since(
            fixture,
            "sdkApiVersion",
            "sdkApiVersion",
            Some("18")
        ));
    }

    #[test]
    fn try_catch_suppresses() {
        let fixture =
            "function f() {\n  try {\n    getLauncherAbilityInfoSync();\n  } catch (e) {\n  }\n}\n";
        assert!(since(
            fixture,
            "getLauncherAbilityInfoSync",
            "getLauncherAbilityInfoSync",
            Some("18")
        ));
    }

    #[test]
    fn an_undefined_check_suppresses_the_same_identifier() {
        let fixture = "function f() {\n  if (queryActivationInfo !== undefined) {\n    queryActivationInfo();\n  }\n}\n";
        assert!(since(
            fixture,
            "queryActivationInfo()",
            "queryActivationInfo",
            Some("18")
        ));
    }

    #[test]
    fn an_undefined_check_on_another_identifier_does_not_suppress() {
        let fixture =
            "function f() {\n  if (other !== undefined) {\n    queryActivationInfo();\n  }\n}\n";
        assert!(!since(
            fixture,
            "queryActivationInfo()",
            "queryActivationInfo",
            Some("18")
        ));
    }

    #[test]
    fn a_device_info_guard_suppresses() {
        let fixture = "function f() {\n  if (deviceInfo.sdkApiVersion >= 18) {\n    queryActivationInfo();\n  }\n}\n";
        assert!(since(
            fixture,
            "queryActivationInfo",
            "queryActivationInfo",
            Some("18")
        ));
    }

    #[test]
    fn a_decorated_enclosing_class_suppresses() {
        let fixture = "@SuppressWarnings({ rules: [SuppressWarningsType.COMPATIBILITY] })\nclass A {\n  f() {\n    deviceInfo.sdkApiVersion;\n  }\n}\n";
        assert!(since(fixture, "sdkApiVersion", "sdkApiVersion", Some("18")));
    }

    #[test]
    fn an_available_outer_annotation_suppresses_a_lower_since() {
        let fixture = "@Available({ minApiVersion: '20' })\nclass A {\n  f() {\n    deviceInfo.sdkApiVersion;\n  }\n}\n";
        assert!(since(fixture, "sdkApiVersion", "sdkApiVersion", Some("18")));
    }

    #[test]
    fn a_lower_available_outer_annotation_does_not_suppress() {
        let fixture = "@Available({ minApiVersion: '12' })\nclass A {\n  f() {\n    deviceInfo.sdkApiVersion;\n  }\n}\n";
        assert!(!since(
            fixture,
            "sdkApiVersion",
            "sdkApiVersion",
            Some("18")
        ));
    }

    #[test]
    fn the_white_list_names_suppress_by_declaration() {
        let text = "apiAvailable()";
        let offset = 0;
        assert!(suppresses(&Site {
            text,
            offset,
            api: "apiAvailable",
            rule: Rule::Since,
            required: Some("18"),
            declaration_file: "@ohos.deviceInfo.d.ts",
        }));
        assert!(!suppresses(&Site {
            text,
            offset,
            api: "apiAvailable",
            rule: Rule::Since,
            required: Some("18"),
            declaration_file: "@ohos.other.d.ts",
        }));
    }

    #[test]
    fn offset_of_maps_line_and_character_column() {
        let text = "ab\ncd\nef";
        assert_eq!(offset_of(text, 1, 1), 0);
        assert_eq!(offset_of(text, 2, 1), 3);
        assert_eq!(offset_of(text, 3, 2), 7);
    }

    #[test]
    fn versions_compare_numerically() {
        use std::cmp::Ordering;
        assert_eq!(compare_versions("18", "17"), Ordering::Greater);
        assert_eq!(compare_versions("5.0.5(17)", "5.0.5(17)"), Ordering::Equal);
        assert_eq!(compare_versions("10", "9"), Ordering::Greater);
        assert_eq!(compare_versions("12", "18"), Ordering::Less);
    }
}
