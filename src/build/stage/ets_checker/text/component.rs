//! 组件属性与嵌套的文本规则：属性名是否存在于组件（含继承）、对象字面量的属性、
//! 受限子组件（`10905201`）与组件嵌套形态。判据全是 `ctx.source` 上的文本扫描。

use super::super::{
    component_accepts, component_blocks, component_children, component_parents, matching_paren,
    parent_restricted_names, split_top_level,
};

/// `Property '<attribute>' does not exist on type '<Component>Attribute'.`
///
/// Measured on a `Text(...).notARealAttribute(1)` chain (8:17) and on a `Column() { … }
/// .alsoNotAReal(2)` chain (10:6): the head identifier of the statement names the component, and
/// every `.name(` after it has to be an attribute that component accepts or inherits.
pub(in super::super) fn attribute_violations_text(
    source: &str,
    statement: (usize, usize),
) -> Vec<(usize, String, String)> {
    let (start, end) = statement;
    let text = &source[start..end];
    let head: String = text
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
        .collect();
    if head.is_empty() {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    // The component a `.name(` belongs to: the last component call at the same nesting depth, or
    // the statement's head when the chain sits outside every block. `Text(…).notAReal(1)` inside a
    // `Column` block is `Text`'s (8:17 of the measurement), while `.alsoNotAReal(2)` after the
    // block's `}` is `Column`'s (10:6).
    let mut depth = 0usize;
    let mut last_component = head.clone();
    let mut last_component_depth = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => depth = depth.saturating_sub(1),
            b'.' => {
                // 只有组件调用或块结束之后的 `.` 才是属性链。`deviceInfo.apiAvailable(11)` 里
                // 的 `.` 读的是导入模块的成员，参考侧对它不按组件属性判
                // （`fixtures/api-available` 的 13:22 无诊断）；带空白的换行链仍算链式调用
                // （`Column() { … }` 换行后 `.alsoNotReal(2)`）。
                let mut look = index;
                while look > 0 && bytes[look - 1].is_ascii_whitespace() {
                    look -= 1;
                }
                if !(look > 0 && matches!(bytes[look - 1], b')' | b'}')) {
                    index += 1;
                    continue;
                }
                let name_start = index + 1;
                let mut cursor = name_start;
                while cursor < bytes.len()
                    && (bytes[cursor].is_ascii_alphanumeric()
                        || bytes[cursor] == b'_'
                        || bytes[cursor] == b'$')
                {
                    cursor += 1;
                }
                let name = &text[name_start..cursor];
                if !name.is_empty() && bytes.get(cursor) == Some(&b'(') {
                    // An attribute attaches to the component call at the *same* nesting depth;
                    // a `.name(` deeper than that sits inside the call's arguments
                    // (`Text(this.sdkState())` is not `Text`'s attribute).
                    // At depth zero the chain belongs to the statement's head (`Column() { … }
                    // .alsoNotReal(2)`); deeper, it belongs to the component call at that same
                    // depth, and a `.name(` deeper still is inside that call's arguments
                    // (`Text(this.sdkState())` is not `Text`'s attribute).
                    let owner = if depth == 0 {
                        head.clone()
                    } else if depth == last_component_depth {
                        last_component.clone()
                    } else {
                        index = cursor;
                        continue;
                    };
                    if component_accepts(&owner, name) == Some(false) {
                        found.push((
                            start + name_start,
                            name.to_string(),
                            format!("{owner}Attribute"),
                        ));
                    }
                    index = cursor;
                    continue;
                }
                index = name_start;
                continue;
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$' => {
                let name_start = index;
                let mut cursor = index;
                while cursor < bytes.len()
                    && (bytes[cursor].is_ascii_alphanumeric()
                        || bytes[cursor] == b'_'
                        || bytes[cursor] == b'$')
                {
                    cursor += 1;
                }
                let name = &text[name_start..cursor];
                if bytes.get(cursor) == Some(&b'(') {
                    last_component = name.to_string();
                    last_component_depth = depth;
                }
                index = cursor;
                continue;
            }
            _ => {}
        }
        index += 1;
    }
    found
}

/// 兜底：没有可用的 [`UiView`] 时退回文本扫描（输出与迁移前一致）。
pub(in super::super) fn object_link_violations_text(
    source: &str,
    structs: &std::collections::HashSet<String>,
    links: &std::collections::HashSet<(String, String, String)>,
    regular: &std::collections::HashSet<(String, String)>,
    owner: Option<&str>,
) -> Vec<(usize, &'static str, String)> {
    let Some(owner) = owner else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for child in structs {
        let needle = format!("{child}(");
        let mut from = 0usize;
        while let Some(at) = source[from..].find(&needle) {
            let start = from + at;
            let open = start + needle.len() - 1;
            let Some(close) = matching_paren(source, open) else {
                break;
            };
            from = close;
            let inside = &source[open + 1..close];
            let trimmed = inside.trim_start();
            let Some(body) = trimmed.strip_prefix('{') else {
                continue;
            };
            let Some(end) = body.rfind('}') else {
                continue;
            };
            let body_start = open + 1 + (inside.len() - trimmed.len()) + 1;
            for item in split_top_level(&body[..end]) {
                let Some(colon) = item.find(':') else {
                    continue;
                };
                let field = item[..colon].trim();
                let value = item[colon + 1..].trim();
                let Some(decorator_name) = links
                    .iter()
                    .find(|(owner, linked, _)| owner == child && linked == field)
                    .map(|(_, _, decorator)| decorator.clone())
                else {
                    continue;
                };
                let Some(local) = value.strip_prefix("this.") else {
                    continue;
                };
                let item_at = body_start + body[..end].find(item.as_str()).unwrap_or(0);
                let value_at = item_at + item.find(value).unwrap_or(0);
                // A `@Link` fed from a property chain deeper than `MAX_LINK_SOURCE_DATA_NESTING_LEVEL`
                // is refused by the reference, which also warns about the assignment:
                // `this.holder.mid.leaf.v` is four names deep against a limit of two
                // (fixtures/r01-max-link-nesting, golden 27:22 and the WARN at 27:25).
                let depth = local.matches('.').count() + 1;
                if depth > 2 {
                    found.push((
                        value_at,
                        "10905364",
                        format!(
                            "The type of the parent component's state variable initializing the '@{decorator_name}' variable '{field}' must match the '@{decorator_name}' variable's declared type."
                        ),
                    ));
                    // The reference pairs the refusal with a warning on the same assignment, and
                    // that warning points just past the chain
                    // (fixtures/r01-max-link-nesting golden: ERROR 27:22, WARN 27:25).
                    found.push((
                        value_at + 1,
                        "10905315-WARN",
                        format!(
                            "The 'regular' property '{field}' cannot be assigned to the '@{decorator_name}' property '{field}'."
                        ),
                    ));
                }
                if !regular.contains(&(owner.to_string(), local.to_string())) {
                    continue;
                }
                found.push((
                    value_at,
                    "10905315",
                    format!(
                        "The 'regular' property '{local}' cannot be assigned to the '@{decorator_name}' property '{field}'."
                    ),
                ));
            }
        }
    }
    found
}

/// `10905219`: a component whose children the SDK restricts, given a child it does not accept.
///
/// Reported at the parent, with the accepted children listed (`fixtures/ui-restricted-children`:
/// `Text` holding a `Text`, 13:7).
pub(in super::super) fn restricted_children_violations_text(
    source: &str,
    body: (usize, usize),
    blocks: &[(String, usize, usize)],
    known: &std::collections::HashSet<String>,
) -> Vec<(usize, String, String)> {
    let mut found = Vec::new();
    // `component_blocks` reports offsets relative to the body text; the caller's window starts
    // there too, so both are taken from the same slice.
    let (start, end) = body;
    let text = &source[start..end];
    for (parent, block_start, block_end) in blocks {
        let Some(allowed) = component_children(parent) else {
            continue;
        };
        let inner = &text[*block_start..*block_end];
        let bytes = inner.as_bytes();
        // `block_start` 指在父组件块自己的 `{` 上（`component_blocks` 的 `after.starts_with('{')`
        // 分支），所以从 1 起扫：从 0 起会把那个 `{` 当成一层嵌套，depth 立刻变成 1，
        // 整个检查静默失效（`fixtures/ui-restricted-children` 的 10905219 因此丢失）。
        let mut index = usize::from(inner.starts_with('{'));
        let mut offending = false;
        // 只看父组件块的直接子层级。`List() { ForEach(… (x) => { ListItem() { Text(x) } }) }`
        // 里的 `Text` 在 `ForEach` 的块内，参考侧不拿 `List` 的子组件限制判它
        // （`fixtures/builder-arrow-call` 与 `list-item-form` 都无诊断）。
        let mut depth = 0usize;
        while index < bytes.len() {
            match bytes[index] {
                b'{' | b'(' | b'[' => {
                    depth += 1;
                    index += 1;
                    continue;
                }
                b'}' | b')' | b']' => {
                    depth = depth.saturating_sub(1);
                    index += 1;
                    continue;
                }
                _ => {}
            }
            if depth > 0 {
                index += 1;
                continue;
            }
            if !(bytes[index].is_ascii_alphabetic() || bytes[index] == b'_') {
                index += 1;
                continue;
            }
            let name_start = index;
            let mut cursor = index;
            while cursor < bytes.len()
                && (bytes[cursor].is_ascii_alphanumeric()
                    || bytes[cursor] == b'_'
                    || bytes[cursor] == b'$')
            {
                cursor += 1;
            }
            let name = &inner[name_start..cursor];
            // `ForEach` / `LazyForEach` / `Repeat` 不是真正的子组件：它们在自身的块里生成
            // 子节点，参考侧不拿父组件的子组件限制判它们
            // （`fixtures/builder-arrow-call`：`List() { ForEach(…) }` 无诊断）。
            if matches!(name, "ForEach" | "LazyForEach" | "Repeat") {
                index = cursor;
                continue;
            }
            if bytes.get(cursor) == Some(&b'(')
                && known.contains(name)
                && !allowed.iter().any(|a| a == name)
            {
                offending = true;
                break;
            }
            index = cursor;
        }
        if offending {
            // The reference anchors at the parent's own name: the last `Name(` before the block
            // opens (`fixtures/ui-restricted-children`: 11:7).
            let before = &text[..*block_start];
            let offset = match before.rfind(&format!("{parent}(")) {
                Some(at) => start + at,
                None => start + *block_start,
            };
            found.push((offset, parent.clone(), allowed.join(",")));
        }
    }
    let _ = body;
    found
}

/// `10905201`: a component nested where only some parents are allowed.
pub(in super::super) fn nesting_violations_text(
    source: &str,
    body: (usize, usize),
) -> Vec<(usize, String, String)> {
    let (start, end) = body;
    let text = &source[start..end];
    let bytes = text.as_bytes();
    let blocks = component_blocks(source, body);
    let mut found = Vec::new();
    // A child is looked for by name anywhere in the body: a leaf component (`Span("x")`) opens no
    // block of its own, so walking the blocks alone misses it.
    let restricted: Vec<String> = blocks
        .iter()
        .map(|(name, _, _)| name.clone())
        .chain(parent_restricted_names())
        .collect();
    for name in restricted {
        let Some(allowed) = component_parents(&name) else {
            continue;
        };
        let mut index = 0usize;
        while let Some(at) = text[index..].find(&format!("{name}(")) {
            let position = index + at;
            let before_is_word = position
                .checked_sub(1)
                .and_then(|previous| bytes.get(previous))
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_' || *byte == b'.');
            index = position + name.len() + 1;
            if before_is_word {
                continue;
            }
            let parent = blocks
                .iter()
                .filter(|(_, inner_start, inner_end)| {
                    inner_start < &position && position < *inner_end
                })
                .max_by_key(|(_, inner_start, _)| *inner_start)
                .map(|(parent, _, _)| parent.clone());
            let Some(parent) = parent else {
                continue;
            };
            if allowed.iter().any(|name| name == &parent) {
                continue;
            }
            found.push((start + position, name.clone(), allowed.join(",")));
        }
    }
    found
}
