//! Criteria that read the source text: literal field completeness, initialization order,
//! `$r` / `$rawfile` resource references, the `build()`-body scans (`text_arity_calls`,
//! `text_field_member_reads`, `text_generic_literal_calls`) and the literal-versus-declared
//! type checks that work on text offsets (`object_literal`, `field_assignment`,
//! `struct_member_violations`).
//!
//! Same contract as the parent: `source: &str` and/or `&Program` in, byte offsets out.

use super::super::super::*;

/// `$r('app.<kind>.<name>')` / `$rawfile('<name>')` 的缺失诊断。
///
/// 参考侧：`Unknown resource name 'not_exist'.`（10903329，锚点在字符串起始 6:15）、
/// `No such 'missing.png' resource in current module.`（10904333，7:13）。
pub(in crate::build::stage::ets_checker) fn missing_resource_refs(
    source: &str,
) -> Vec<(usize, &'static str, String)> {
    let table = resource_names_cell()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some((names, rawfiles)) = table else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("$r(") {
        let start = from + at;
        let after = &source[start + 3..];
        let Some(close) = after.find(')') else {
            break;
        };
        from = start + 3;
        let inner = after[..close].trim();
        let Some(quoted) = inner.strip_prefix('\'') else {
            continue;
        };
        let Some(value) = quoted.strip_suffix('\'') else {
            continue;
        };
        // 对象属性的值位置不判：`title: { title: $r(...) }`、`backgroundColor: $r(...)` 都是
        // 对象字面量的值，参考侧对这些缺失名字一条都不报（`fixtures/proxy-group-item`
        // 重生成 golden 后 `diagnostics.txt` 仍是 0 行，而 `fixtures/resource-missing-ref`
        // 的 `Text($r('app.string.not_exist'))` 要报 `Unknown resource name`）。
        if source[..start].trim_end().ends_with(':') {
            continue;
        }
        let resource_at = start + 3 + (after.len() - after.trim_start().len());
        // 参考侧 `resourceCheck`（`validate_ui_syntax.js`）按 source -> type -> name 三层判，
        // 哪一层先缺就报哪一层的码：`$r('nosource.string.x')` 报 10903331、`$r('app.notatype.x')`
        // 报 10903330、只有 source 与 type 都在表里时才轮到 10903329
        // （`fixtures/resource-unknown-type` 的实跑 golden 就是这两条）。
        let Some((source_name, rest)) = value.split_once('.') else {
            continue;
        };
        // `sys` 资源来自 SDK，hvolt 没有它的名字表，与改动前一样不判。
        if source_name == "sys" {
            continue;
        }
        if source_name != "app" {
            found.push((
                resource_at,
                "10903331",
                format!("Unknown resource source '{source_name}'."),
            ));
            continue;
        }
        let Some((kind, name)) = rest.split_once('.') else {
            continue;
        };
        if !names.iter().any(|(k, _)| k == kind) {
            found.push((
                resource_at,
                "10903330",
                format!("Unknown resource type '{kind}'."),
            ));
            continue;
        }
        if names.contains(&(kind.to_string(), name.to_string())) {
            continue;
        }
        found.push((
            resource_at,
            "10903329",
            format!("Unknown resource name '{name}'."),
        ));
    }
    let mut from = 0usize;
    while let Some(at) = source[from..].find("$rawfile(") {
        let start = from + at;
        let after = &source[start + "$rawfile(".len()..];
        let Some(close) = after.find(')') else {
            break;
        };
        from = start + "$rawfile(".len();
        let inner = after[..close].trim();
        let Some(quoted) = inner.strip_prefix('\'') else {
            continue;
        };
        let Some(value) = quoted.strip_suffix('\'') else {
            continue;
        };
        // 参考侧的锚点是 `$rawfile` 的 `$`（7:13），不是参数字符串。
        let at = start;
        if rawfiles.contains(value) {
            continue;
        }
        found.push((
            at,
            "10904333",
            format!("No such '{value}' resource in current module."),
        ));
    }
    found.sort_unstable();
    found
}

/// `typeof <module>` 上不存在的成员，从源码文本看。
///
/// 页面的 `build()` 体在解析视图里被抹白（`blank_build_bodies`），AST 里没有那个表达式，
/// 所以这里按文本扫 `本地名.成员`，锚点在成员名上（`fixtures/system-module-member` 的 8:24）。
pub(in crate::build::stage::ets_checker) fn system_member_reads(
    source: &str,
    imports: &std::collections::HashMap<String, String>,
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    // A parameter of the same name shadows the import, and this scan has no scope to tell them
    // apart: `import data from '@ohos.telephony.data'` next to a callback parameter `data` turned
    // that parameter's `data.length` into a module-member read.
    let shadowed = parameter_names(source);
    for (local, request) in imports {
        if shadowed.contains(local) {
            continue;
        }
        let needle = format!("{local}.");
        let mut from = 0usize;
        while let Some(at) = source[from..].find(&needle) {
            let start = from + at;
            from = start + needle.len();
            let boundary = !source[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.');
            if !boundary {
                continue;
            }
            let rest = &source[start + needle.len()..];
            let member: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if member.is_empty() {
                continue;
            }
            // 类型位置上的 `ns.Type` 不是值读取：`const mgr: resourceManager.ResourceManager = …`、
            // `… as common.UIAbilityContext`、`x extends ns.Base`。
            // `fixtures/configuration-page` 的 1165:95 是 `as common.UIAbilityContext`，参考侧不报；
            // 而 `fixtures/system-module-member` 的 8:24 是 `util.AutoFinalizer === undefined`，
            // 那是值位置，参考侧要报。
            let prefix = source[..start].trim_end();
            if prefix.ends_with(':')
                || prefix.ends_with("as")
                || prefix.ends_with("extends")
                || prefix.ends_with("implements")
            {
                continue;
            }
            // 成员名首字母大写的是枚举成员或类静态成员，不是模块自己的导出名：
            // `KeyCode.KEYCODE_ESCAPE`、`AppStorageV2.connect` 的 `connect` 走的是类型成员，
            // 参考侧对它们不按「模块没有这个导出」判
            // （`fixtures/declare-enum-value`、`fixtures/kit-arkui-state` 金标里都没有诊断，
            // 而 `fixtures/system-module-member` 的小写 `notAReal` 要报）。
            // 大写成员只在「这个名字确实是本模块声明过的名字」时才判：`util.AutoFinalizer`
            // 是模块里的 interface，落在类型空间，`typeof util` 上没有它，参考侧要报
            // （`fixtures/system-module-member` 的 8:24）。而 `KeyCode.KEYCODE_ESCAPE`、
            // `AppStorageV2.connect` 是具名导入的**值**的成员，模块顶层没有这些名字，
            // 参考侧不报（`fixtures/declare-enum-value`、`fixtures/kit-arkui-state`）。
            if member
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_uppercase())
                && system_module_has_symbol(request, &member) != Some(true)
            {
                continue;
            }
            if system_module_has_value(request, &member) != Some(false) {
                continue;
            }
            found.push((
                start + needle.len(),
                trace_rule(
                    "L636",
                    format!("Property '{member}' does not exist on type 'typeof {local}'."),
                ),
            ));
        }
    }
    found.sort_unstable();
    found
}

/// `as any` / `as unknown` in the source text: casts inside a `build()` body are blanked in the
/// parse view, so they are found here (see [`Checker::visit_ts_as_expression`]).
pub(in crate::build::stage::ets_checker) fn text_any_unknown_casts(
    source: &str,
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for keyword in ["unknown", "any"] {
        let needle = format!(" as {keyword}");
        let mut from = 0usize;
        while let Some(at) = source[from..].find(&needle) {
            let start = from + at;
            from = start + needle.len();
            let after = source.get(from..from + 1).unwrap_or(" ");
            if after
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
            {
                // ` as unknownThing` names another type.
                continue;
            }
            if after == "." {
                // ` as unknown.foo` is a property read on a cast, not this rule.
                continue;
            }
            found.push((
                start + " as ".len(),
                "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                    .to_string(),
            ));
        }
    }
    found.sort_unstable();
    found
}

/// `arkts-no-method-reassignment`（10605052）：给对象的方法名重新赋值。
///
/// 参考侧 `Reassigning object methods is not supported (arkts-no-method-reassignment)`，
/// 锚点在赋值左侧的对象起始（`fixtures/arkts-method-reassignment` 的 14:3，
/// `target.method = () => 2;`）。方法名表只含 `MethodDefinition`，同名的数据字段不误报。
pub(in crate::build::stage::ets_checker) fn text_method_reassignments(
    source: &str,
    methods: &std::collections::HashMap<String, std::collections::HashSet<String>>,
    locals: &std::collections::HashMap<String, String>,
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (local, class) in locals {
        let base = class.split('<').next().unwrap_or(class);
        let Some(names) = methods.get(base) else {
            continue;
        };
        for name in names {
            let needle = format!("{local}.{name} =");
            let mut from = 0usize;
            while let Some(at) = source[from..].find(&needle) {
                let start = from + at;
                from = start + needle.len();
                let boundary = !source[..start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.');
                if !boundary {
                    continue;
                }
                // `==` 是比较，不是赋值。
                if source[from..].starts_with('=') {
                    continue;
                }
                found.push((
                    start,
                    "Reassigning object methods is not supported (arkts-no-method-reassignment)"
                        .to_string(),
                ));
            }
        }
    }
    found.sort_unstable();
    found
}

/// `build()` 体里 `this.<字段>.<成员>`：字段的类型（接口）没有那个成员。
///
/// 参考侧 `Property 'missing' does not exist on type 'Shape'.`（
/// `fixtures/type-field-member-in-build` 的 12:24）。字段类型来自 struct 的字段声明，成员表
/// 来自本文件的接口。`build()` 体在解析视图里被抹白，所以按源码文本判。
pub(in crate::build::stage::ets_checker) fn text_field_member_reads(
    source: &str,
    field_types: &std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    member_types: &std::collections::HashMap<String, std::collections::HashMap<String, String>>,
) -> Vec<(usize, String)> {
    use std::collections::HashMap;
    // 字段名 → 它声明的类型名（各 struct 的并集：同一个字段名在两个 struct 里指向同一类型时
    // 才参与判定，指向不同类型时跳过，避免误报）。
    let mut field_type: HashMap<String, Option<String>> = HashMap::new();
    for fields in field_types.values() {
        for (field, spelling) in fields {
            let base: String = spelling
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if base.is_empty() || !member_types.contains_key(&base) {
                continue;
            }
            match field_type.get(field) {
                None => {
                    field_type.insert(field.clone(), Some(base));
                }
                Some(Some(existing)) if *existing != base => {
                    field_type.insert(field.clone(), None);
                }
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    for (field, spelling) in field_type {
        let Some(spelling) = spelling else {
            continue;
        };
        let Some(members) = member_types.get(&spelling) else {
            continue;
        };
        if members.is_empty() {
            continue;
        }
        let needle = format!("this.{field}.");
        let mut from = 0usize;
        while let Some(at) = source[from..].find(&needle) {
            let start = from + at;
            from = start + needle.len();
            let boundary = !source[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.');
            if !boundary {
                continue;
            }
            let rest = &source[from..];
            let member: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if member.is_empty() || members.contains_key(&member) {
                continue;
            }
            found.push((
                from,
                trace_rule(
                    "L945",
                    format!("Property '{member}' does not exist on type '{spelling}'."),
                ),
            ));
        }
    }
    found.sort_unstable();
    found
}

/// `build()` 体里少传实参的调用：`pair(1)` 而 `pair(first, second)`。
///
/// 参考侧 `Expected 2 arguments, but got 1.`（`fixtures/type-arity-in-build` 的 10:15，锚点在
/// 函数名）。`build()` 体在解析视图里被抹白，`declared_arity` 那条 AST 判定看不到它，所以这里
/// 按源码数实参的顶层逗号。
pub(in crate::build::stage::ets_checker) fn text_arity_calls(
    source: &str,
    arity: &std::collections::HashMap<String, (usize, usize)>,
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (name, (minimum, maximum)) in arity {
        let needle = format!("{name}(");
        let mut from = 0usize;
        while let Some(at) = source[from..].find(&needle) {
            let start = from + at;
            let open = start + needle.len() - 1;
            from = open + 1;
            let boundary = !source[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.');
            if !boundary {
                continue;
            }
            // 声明不是调用：`function build(...)` 与组件的 `build() {` 方法头。
            let line_start = source[..start].rfind('\n').map(|at| at + 1).unwrap_or(0);
            let line_text = source[line_start..].split('\n').next().unwrap_or("").trim();
            if source[..start].trim_end().ends_with("function")
                || line_text == "build() {"
                || line_text == "build(){}"
            {
                continue;
            }
            // 取到配对的 `)`，数顶层逗号。
            let mut depth = 1usize;
            let bytes = source.as_bytes();
            let mut index = open + 1;
            let mut commas = 0usize;
            let mut empty = true;
            while index < bytes.len() {
                match bytes[index] {
                    // 一个对象或数组字面量也是实参：`f({})` 传了一个。
                    b'(' | b'[' | b'{' => {
                        depth += 1;
                        empty = false;
                    }
                    b')' | b']' | b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    b',' if depth == 1 => commas += 1,
                    b' ' | b'\t' | b'\n' | b'\r' => {}
                    _ => empty = false,
                }
                index += 1;
            }
            if depth != 0 {
                continue;
            }
            let provided = if empty { 0 } else { commas + 1 };
            if provided >= *minimum || provided > *maximum {
                continue;
            }
            found.push((
                start,
                format!("Expected {minimum} arguments, but got {provided}."),
            ));
        }
    }
    found.sort_unstable();
    found
}

/// `build()` 体里传给接口参数的对象字面量缺了必填字段。
///
/// 参考侧：`Argument of type '{ width: number; }' is not assignable to parameter of type
/// 'Shape'.` 后接 `Property 'height' is missing in type '{ width: number; }' but required in
/// type 'Shape'.`（`fixtures/type-missing-field-in-build` 的 15:21，锚点在 `{`）。
/// `build()` 体在解析视图里被抹白，所以这里从源码取：接口 → 必填字段，函数 → 首参的接口名，
/// 再判调用点的字面量。
pub(in crate::build::stage::ets_checker) fn text_missing_literal_fields(
    source: &str,
) -> Vec<(usize, String)> {
    use std::collections::{HashMap, HashSet};
    // 接口 → 必填字段（名字与拼写类型）。
    let mut interfaces: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed
            .strip_prefix("interface ")
            .or_else(|| trimmed.strip_prefix("export interface "))
        else {
            continue;
        };
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if name.is_empty() {
            continue;
        }
        let mut fields = Vec::new();
        for body_line in lines.by_ref() {
            let body = body_line.trim();
            if body == "}" {
                break;
            }
            let Some(colon) = body.find(':') else {
                continue;
            };
            let key = body[..colon].trim();
            if key.is_empty() || key.starts_with("//") || key.starts_with('*') || key.ends_with('?')
            {
                continue;
            }
            let spelling: String = body[colon + 1..]
                .trim()
                .trim_end_matches(';')
                .trim()
                .to_string();
            fields.push((key.to_string(), spelling));
        }
        interfaces.insert(name, fields);
    }
    if interfaces.is_empty() {
        return Vec::new();
    }
    // 函数 → 首参的接口名。
    let mut takes: HashMap<String, String> = HashMap::new();
    for line in source.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed
            .strip_prefix("function ")
            .or_else(|| trimmed.strip_prefix("export function "))
        else {
            continue;
        };
        let Some(open) = rest.find('(') else {
            continue;
        };
        let Some(close) = rest.find(')') else {
            continue;
        };
        let params = &rest[open + 1..close];
        let function_name: String = rest[..open]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if function_name.is_empty() {
            continue;
        }
        let Some(colon) = params.find(':') else {
            continue;
        };
        let spelling = params[colon + 1..].trim();
        if interfaces.contains_key(spelling) {
            takes.insert(function_name, spelling.to_string());
        }
    }
    if takes.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for (function, interface) in takes {
        let needle = format!("{function}({{");
        let mut from = 0usize;
        while let Some(at) = source[from..].find(&needle) {
            let start = from + at;
            // `needle` 末字符是字面量的 `{`：锚点在那里，字段从它之后开始。
            let open = start + needle.len() - 1;
            from = open + 1;
            let boundary = !source[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.');
            if !boundary {
                continue;
            }
            let Some(close) = source[open + 1..].find('}') else {
                continue;
            };
            let literal = &source[open + 1..open + 1 + close];
            // `{ x, y }` 是简写属性（键名就是标识符），`{ x: 1 }` 是键值对；两者都算提供了键。
            // 把 `{ x, y }` 当成缺字段会误报解构参数（`fixtures/arkts-destructuring` 的
            // `function destructParam({ x, y }: Point)`）。
            let present: HashSet<String> = literal
                .split(',')
                .filter_map(|entry| {
                    let entry = entry.trim();
                    if entry.is_empty() {
                        return None;
                    }
                    Some(match entry.split_once(':') {
                        Some((key, _)) => key.trim().to_string(),
                        None => entry.to_string(),
                    })
                })
                .collect();
            let Some(fields) = interfaces.get(&interface) else {
                continue;
            };
            let missing: Vec<&(String, String)> = fields
                .iter()
                .filter(|(key, _)| !present.contains(key))
                .collect();
            if missing.is_empty() {
                continue;
            }
            // `{ width: number; }`：键与它写的类型，按字面量里的顺序。
            let mut spelled = String::new();
            for entry in literal.split(',') {
                let Some((key, value)) = entry.split_once(':') else {
                    continue;
                };
                let key = key.trim();
                if key.is_empty() {
                    continue;
                }
                let spelling = match value.trim().chars().next() {
                    Some('"') | Some('\'') => "string",
                    Some(c) if c.is_ascii_digit() => "number",
                    Some('t') | Some('f') => "boolean",
                    _ => "unknown",
                };
                spelled.push_str(&format!("{key}: {spelling}; "));
            }
            let rendered = format!("{{ {spelled}}}");
            let (first, _) = missing[0];
            found.push((
                open,
                format!(
                    "Argument of type '{rendered}' is not assignable to parameter of type '{interface}'. Property '{first}' is missing in type '{rendered}' but required in type '{interface}'."
                ),
            ));
        }
    }
    found.sort_unstable();
    found
}

/// 泛型函数在 `build()` 体里的实参：`identity('text')` 与 `identity<T extends number>` 冲突。
///
/// 页面 `build()` 体在解析视图里是抹白的，`function_parameter_types` 那条 AST 判定看不到它，
/// 所以这里从源码文本取两个表：函数名 → 类型参数约束，再判调用点上字面量实参的类型。
/// 锚点在字面量起始（`fixtures/type-generic-constraint` 的 10:24）。
pub(in crate::build::stage::ets_checker) fn text_generic_literal_calls(
    source: &str,
) -> Vec<(usize, String)> {
    use std::collections::HashMap;
    // 函数名 → 约束拼写（只收单类型参数且参数类型就是该参数的函数）。
    let mut constraints: HashMap<String, &'static str> = HashMap::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("function ") {
        let start = from + at;
        from = start + "function ".len();
        let rest = &source[from..];
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if name.is_empty() {
            continue;
        }
        let after_name = from + name.len();
        let Some(open) = source[after_name..].find('<') else {
            continue;
        };
        if open > 8 {
            // `function f(a: number)` has no type parameter list; a `<` far away is a comparison.
            continue;
        }
        let Some(close) = source[after_name + open..].find('>') else {
            continue;
        };
        let params = &source[after_name + open + 1..after_name + open + close];
        let Some((_, constraint)) = params.split_once(" extends ") else {
            continue;
        };
        let spelling = match constraint.trim() {
            "number" => "number",
            "string" => "string",
            "boolean" => "boolean",
            _ => continue,
        };
        constraints.insert(name, spelling);
    }
    if constraints.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for (name, constraint) in constraints {
        let needle = format!("{name}(");
        let mut from = 0usize;
        while let Some(at) = source[from..].find(&needle) {
            let start = from + at;
            from = start + needle.len();
            let boundary = !source[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.');
            if !boundary {
                continue;
            }
            let argument_at = start + needle.len();
            let rest = &source[argument_at..];
            let (spelling, printed) = match rest.chars().next() {
                Some('\'') | Some('"') => ("string", "string"),
                Some(c) if c.is_ascii_digit() => ("number", "number"),
                _ => continue,
            };
            if spelling == constraint {
                continue;
            }
            found.push((
                argument_at,
                format!(
                    "Argument of type '{printed}' is not assignable to parameter of type '{constraint}'."
                ),
            ));
        }
    }
    found.sort_unstable();
    found
}

/// Literals declared to be an index-signature interface: the `{` and each key whose literal
/// disagrees with the index type.
pub(in crate::build::stage::ets_checker) fn index_signature_literal_violations(
    source: &str,
    tables: &std::collections::HashMap<String, (usize, String)>,
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (name, (_, spelling)) in tables {
        let needle = format!(": {name} =");
        let mut from = 0usize;
        while let Some(at) = source[from..].find(&needle) {
            let start = from + at + needle.len();
            from = start;
            let Some(brace_rel) = source[start..].find('{') else {
                break;
            };
            let brace = start + brace_rel;
            let Some(close) = matching_brace(source, brace) else {
                break;
            };
            found.push((
                brace,
                "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)"
                    .to_string(),
            ));
            let body = &source[brace + 1..close];
            let mut cursor = 0usize;
            for part in body.split(',') {
                let piece = part.trim();
                if let Some(colon) = piece.find(':') {
                    let key = piece[..colon].trim().trim_matches(['"', '\'']);
                    if !key.is_empty() {
                        let value = piece[colon + 1..].trim();
                        let literal = if value.starts_with('"') || value.starts_with('\'') {
                            Some("string")
                        } else if value.starts_with(|c: char| c.is_ascii_digit()) {
                            Some("number")
                        } else if value.starts_with("true") || value.starts_with("false") {
                            Some("boolean")
                        } else {
                            None
                        };
                        if let Some(literal) = literal {
                            if literal != spelling {
                                let key_at = body[cursor..]
                                    .find(key)
                                    .map(|found| brace + 1 + cursor + found);
                                if let Some(key_at) = key_at {
                                    found.push((
                                        key_at,
                                        trace_rule("L11061", format!(
                                            "Type '{literal}' is not assignable to type '{spelling}'."
                                        )),
                                    ));
                                }
                            }
                        }
                    }
                }
                cursor += part.len() + 1;
            }
        }
    }
    found.sort_unstable();
    found
}

/// `$r(...)` 的实参必须是 `xxx.yyy.zzz` 三段（10905332）。
///
/// 实测 `fixtures/resource-two-segments`（`app.string`）与
/// `fixtures/resource-one-segment`（`app`）都是 6:15，锚在字符串的起始引号上。
pub(in crate::build::stage::ets_checker) fn resource_format_violations(source: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let mut offset = 0usize;
    for line in source.split('\n') {
        let mut from = 0usize;
        while let Some(at) = line[from..].find("$r(") {
            let call = from + at + 3;
            from = call;
            let rest = line[call..].trim_start();
            let skipped = line[call..].len() - rest.len();
            let Some(quoted) = rest.strip_prefix('\'') else {
                continue;
            };
            let Some(close) = quoted.find('\'') else {
                continue;
            };
            if quoted[..close].split('.').count() != 3 {
                found.push(offset + call + skipped);
            }
        }
        offset += line.len() + 1;
    }
    found
}

pub(in crate::build::stage::ets_checker) fn forbidden_initialization_violations(
    source: &str,
) -> Vec<(usize, String, String, String, &'static str)> {
    // @Consume 一族是 10905317；@Local 是 V2 的 10905324，措辞相同、码不同
    // （实测 fixtures/v2-local-passed-from-parent 19:26）。
    const FORBIDDEN: [&str; 4] = ["Consume", "LocalStorageProp", "LocalStorageLink", "Local"];
    let masked = mask_literals(source);
    let lines: Vec<&str> = masked.split('\n').collect();
    // struct 名 -> (属性名, 装饰器名)
    let mut forbidden: std::collections::HashMap<String, (String, String, &'static str)> =
        std::collections::HashMap::new();
    let mut struct_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut current: Option<String> = None;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("struct ") {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            struct_names.insert(name.clone());
            current = Some(name);
        }
        // 无装饰器的普通属性：V2 组件的这类属性同样不能被父组件传值，措辞是
        // The 'regular' property ...（实测 fixtures/v2-plain-prop-passed 19:26）。
        if !trimmed.starts_with('@') && !trimmed.starts_with("struct ") && !trimmed.is_empty() {
            if let Some(struct_name) = current.clone() {
                let is_v2 = decorators_before(&masked, struct_offset_of(&lines, index))
                    .is_some_and(|list| {
                        list.iter().any(|(_, decorator)| decorator == "ComponentV2")
                    });
                if is_v2 {
                    let plain: String = trimmed
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                        .collect();
                    if !plain.is_empty() && trimmed[plain.len()..].trim_start().starts_with(':') {
                        forbidden.entry(struct_name).or_insert((
                            plain,
                            "regular".to_string(),
                            "10905324",
                        ));
                    }
                }
            }
        }
        // V2 组件里的 V1 装饰器属性同样不可被父组件传值，措辞与无装饰器属性一致：
        // The 'regular' property ...（实测 fixtures/v2-prop-decorator 19:18）。
        const V1_ONLY: [&str; 7] = [
            "Prop",
            "State",
            "Link",
            "Provide",
            "ObjectLink",
            "Watch",
            "Track",
        ];
        for tag in V1_ONLY {
            let needle = format!("@{tag}");
            let Some(rest) = trimmed.strip_prefix(needle.as_str()) else {
                continue;
            };
            let Some(struct_name) = current.clone() else {
                continue;
            };
            let is_v2 = decorators_before(&masked, struct_offset_of(&lines, index))
                .is_some_and(|list| list.iter().any(|(_, decorator)| decorator == "ComponentV2"));
            if !is_v2 {
                continue;
            }
            // `@Track` 后面跟的是属性名，与其它一样取到冒号为止。
            let property: String = rest
                .trim_start()
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if !property.is_empty() {
                forbidden.entry(struct_name).or_insert((
                    property,
                    "regular".to_string(),
                    "10905324",
                ));
            }
        }
        for tag in FORBIDDEN {
            let needle = format!("@{tag}");
            let Some(rest) = trimmed.strip_prefix(needle.as_str()) else {
                continue;
            };
            let Some(struct_name) = current.clone() else {
                continue;
            };
            let mut cursor_text = rest.trim_start();
            while let Some(inner) = cursor_text.strip_prefix('@') {
                let inner_name: String = inner
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                cursor_text = inner[inner_name.len()..].trim_start();
                if let Some(paren) = cursor_text.strip_prefix('(') {
                    if let Some(close) = paren.find(')') {
                        cursor_text = paren[close + 1..].trim_start();
                    }
                }
            }
            let property: String = cursor_text
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if !property.is_empty() {
                let code = if tag == "Local" {
                    "10905324"
                } else {
                    "10905317"
                };
                forbidden
                    .entry(struct_name)
                    .or_insert((property, tag.to_string(), code));
            }
        }
    }
    let mut found = Vec::new();
    let mut offset = 0usize;
    for line in &lines {
        let trimmed = line.trim_start();
        let head: String = trimmed
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !head.is_empty() && struct_names.contains(&head) {
            let after = &trimmed[head.len()..];
            if let Some(args) = after.strip_prefix("({") {
                if let Some((property, decorator, code)) = forbidden.get(&head) {
                    // 构造调用的属性列表里出现过这个名字才报。
                    let needle = format!("{property}:");
                    if let Some(at) = args.find(needle.as_str()) {
                        let base = line.len() - trimmed.len() + head.len() + 2 + at;
                        found.push((
                            offset + base,
                            head.clone(),
                            property.clone(),
                            decorator.clone(),
                            *code,
                        ));
                    }
                }
            }
        }
        offset += line.len() + 1;
    }
    found
}

/// 子组件的 `@Require` 属性没有被父组件通过构造器初始化（10905359）。
///
/// 实测 `fixtures/child-required-not-passed` 17:7：`RequiredChild()` 没传
/// `@Require @Prop value`，锚在构造调用的组件名上。
pub(in crate::build::stage::ets_checker) fn required_not_initialized_violations(
    source: &str,
) -> Vec<(usize, String, String, &'static str)> {
    let masked = mask_literals(source);
    let lines: Vec<&str> = masked.split("\n").collect();
    // struct 名 -> (属性名, 码)。码取决于这个 struct 是不是 @ComponentV2：
    // V2 里 @Require 是 10905321，V1 里是 10905359（各有 fixture）。
    let mut required: std::collections::HashMap<String, (String, &'static str)> =
        std::collections::HashMap::new();
    let mut struct_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut current: Option<String> = None;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("struct ") {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            struct_names.insert(name.clone());
            current = Some(name);
        }
        // @Require 走 10905359/10905321；@Link 与 @ObjectLink 走 10905316。
        let mut entry_code: Option<&'static str> = None;
        let mut matched_tag = "";
        for (tag, code) in [
            ("@Require", "10905359"),
            ("@Link", "10905316"),
            ("@ObjectLink", "10905316"),
        ] {
            if trimmed.starts_with(tag) {
                matched_tag = tag;
                entry_code = Some(code);
                break;
            }
        }
        let Some(default_code) = entry_code else {
            continue;
        };
        let rest = &trimmed[matched_tag.len()..];
        let Some(struct_name) = current.clone() else {
            continue;
        };
        let mut cursor_text = rest.trim_start();
        while let Some(inner) = cursor_text.strip_prefix('@') {
            let inner_name: String = inner
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            cursor_text = inner[inner_name.len()..].trim_start();
            if let Some(paren) = cursor_text.strip_prefix('(') {
                if let Some(close) = paren.find(')') {
                    cursor_text = paren[close + 1..].trim_start();
                }
            }
        }
        let property: String = cursor_text
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if property.is_empty() {
            continue;
        }
        // 往上几行找这个 struct 的装饰器，判断是不是 V2。
        let mut is_v2 = false;
        let mut cursor_index = index;
        let mut struct_index = None;
        while cursor_index > 0 {
            cursor_index -= 1;
            if lines[cursor_index].trim_start().starts_with("struct ") {
                struct_index = Some(cursor_index);
                break;
            }
            if index - cursor_index > 6 {
                break;
            }
        }
        if let Some(si) = struct_index {
            let mut j = si;
            while j > 0 {
                j -= 1;
                let decorated = lines[j].trim_start();
                if decorated.starts_with("@ComponentV2") {
                    is_v2 = true;
                    break;
                }
                if !decorated.starts_with('@') {
                    break;
                }
            }
        }
        let code = if default_code == "10905359" && is_v2 {
            "10905321"
        } else {
            default_code
        };
        required.entry(struct_name).or_insert((property, code));
    }
    let mut found = Vec::new();
    let mut offset = 0usize;
    for line in &lines {
        let trimmed = line.trim_start();
        let head: String = trimmed
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !head.is_empty() && struct_names.contains(&head) {
            let after = &trimmed[head.len()..];
            if after.starts_with("()") {
                if let Some((property, code)) = required.get(&head) {
                    found.push((
                        offset + (line.len() - trimmed.len()),
                        head.clone(),
                        property.clone(),
                        *code,
                    ));
                }
            }
        }
        offset += line.len() + 1;
    }
    found
}

/// A property of an object literal whose literal value disagrees with the declared member type:
/// `{ count: "s" }` against `interface Holder { count: number }`.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn object_literal_violations(
    literal: &oxc_ast::ast::ObjectExpression<'_>,
    expected: &std::collections::HashMap<String, String>,
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for property in &literal.properties {
        let ObjectPropertyKind::ObjectProperty(property) = property else {
            continue;
        };
        let PropertyKey::StaticIdentifier(key) = &property.key else {
            continue;
        };
        let Some(wanted) = expected.get(key.name.as_str()) else {
            continue;
        };
        // 只有三种字面量类型能与成员类型直接比；接口/类/数组等成员类型只判存在性，
        // 比值交给它们自己的检查（否则 `icon: $r(…)` 会被比成 string vs object）。
        if !matches!(wanted.as_str(), "number" | "string" | "boolean") {
            continue;
        }
        let found_spelling = match &property.value {
            Expression::StringLiteral(_) => "string",
            Expression::NumericLiteral(_) => "number",
            Expression::BooleanLiteral(_) => "boolean",
            _ => continue,
        };
        if found_spelling != wanted {
            found.push((
                key.span.start as usize,
                trace_rule(
                    "L13145",
                    format!("Type '{found_spelling}' is not assignable to type '{wanted}'."),
                ),
            ));
        }
    }
    found
}

/// `this.<field> = "s"` where the declaration types that field `number`: reported at the `this`
/// (measured 16:5 of `fixtures/type-field-assign`).
pub(in crate::build::stage::ets_checker) fn field_assignment_violations(
    source: &str,
    structs: &std::collections::HashMap<String, std::collections::HashMap<String, String>>,
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("this.") {
        let start = from + at;
        let after = start + "this.".len();
        let member: String = source[after..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        from = after;
        if member.is_empty() {
            continue;
        }
        // An assignment only: `=` that is not `==`, `===`, `=>`.
        let rest = &source[after + member.len()..];
        let trimmed = rest.trim_start();
        if !trimmed.starts_with('=') {
            continue;
        }
        let after_equals = &trimmed[1..];
        if after_equals.starts_with('=') || after_equals.starts_with('>') {
            continue;
        }
        let value = after_equals.trim_start();
        let spelled = if value.starts_with('"') || value.starts_with('\'') {
            "string"
        } else if value.starts_with(|c: char| c.is_ascii_digit()) {
            "number"
        } else if value.starts_with("true") || value.starts_with("false") {
            "boolean"
        } else {
            continue;
        };
        let Some(owner) = enclosing_declaration(source, start) else {
            continue;
        };
        let Some(fields) = structs.get(&owner) else {
            continue;
        };
        let Some(expected) = fields.get(&member) else {
            continue;
        };
        if spelled != expected {
            found.push((
                start,
                trace_rule(
                    "L13529",
                    format!("Type '{spelled}' is not assignable to type '{expected}'."),
                ),
            ));
        }
    }
    found
}

/// `this.<name>` where the enclosing class or struct declares no such member: the reference reports
/// `Property 'notAField' does not exist on type 'FieldProbe'.` at the name (measured 8:35 of
/// `fixtures/type-struct-member`).
///
/// The page's build body is blanked out of the checked view, so the occurrences are read from the
/// file's own text. The owner is the declaration the `this` sits in — a `class Box` member is known
/// from `Box`, and a page's member from the struct (`fixtures/type-generic-member` caught the first
/// attempt, which only knew struct members).
pub(in crate::build::stage::ets_checker) fn struct_member_violations(
    source: &str,
    members: &std::collections::HashMap<String, std::collections::HashSet<String>>,
    inherited: &std::collections::HashSet<String>,
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("this.") {
        let start = from + at;
        let after = start + "this.".len();
        let member: String = source[after..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        from = after;
        if member.is_empty() {
            continue;
        }
        let Some(owner) = enclosing_declaration(source, start) else {
            continue;
        };
        let Some(known) = members.get(&owner) else {
            continue;
        };
        if known.is_empty() {
            continue;
        }
        // 带 `extends`/`implements` 的 struct 不再判成员。
        if inherited.contains(&owner) {
            continue;
        }
        if known.contains(member.as_str()) {
            continue;
        }
        // `this.$name` 是 `$$` 双向绑定的写法，名字在编译期生成，不是声明的成员
        // （`fixtures/link-dollar-arg` 的 8:33，参考侧无诊断）。
        if member.starts_with('$') {
            continue;
        }
        // 调用形式 `this.name(...)` 可能是从组件基类继承的方法（`ViewPU.getUIContext`）：
        // 成员表只收本文件声明的成员，判不了继承关系，这一形态不在这里报
        // （`fixtures/member-shapes` 的 `private scroller = this.getUIContext()` 参考侧无诊断）。
        if source[after + member.len()..].starts_with('(') {
            continue;
        }
        found.push((
            after,
            trace_rule(
                "L13591",
                format!("Property '{member}' does not exist on type '{owner}'."),
            ),
        ));
    }
    found
}
