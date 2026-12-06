// Component and decorator declaration rules: what a `struct`/`@Component` declaration
// must and must not contain, and which names a `declare` block may introduce. Text
// scans over `ctx.source`.

use super::super::{trace_rule, ArktsRule, CheckCtx};
use crate::build::stage::trace;

/// `@CustomDialog` 的结构体里没有 `CustomDialogController` 属性：参考侧报
/// `The '@CustomDialog' decorated custom component must contain a property of the
/// CustomDialogController type.`，锚在 struct 名
/// （`fixtures/ui-custom-dialog-and-builder` 的 2:7）。
pub(in crate::build::stage::ets_checker) struct CustomDialogControllerProperty;

impl ArktsRule for CustomDialogControllerProperty {
    fn id(&self) -> &'static str {
        "ui-custom-dialog-controller"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let lines: Vec<&str> = ctx.source.lines().collect();
        let mut offset = 0usize;
        let starts: Vec<usize> = lines
            .iter()
            .map(|line| {
                let start = offset;
                offset += line.len() + 1;
                start
            })
            .collect();
        for (index, line) in lines.iter().enumerate() {
            if line.trim() != "@CustomDialog" {
                continue;
            }
            let Some(declaration) = lines.get(index + 1) else {
                continue;
            };
            let Some(rest) = declaration.trim_start().strip_prefix("struct ") else {
                continue;
            };
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let Some(open) = declaration.find('{') else {
                continue;
            };
            // 找配对的 `}`：同层的第一个只含 `}` 的行。
            let mut depth = 0i32;
            let mut has_controller = false;
            for body_line in &lines[index + 1..] {
                depth += body_line.matches('{').count() as i32;
                depth -= body_line.matches('}').count() as i32;
                if body_line.contains("CustomDialogController") {
                    has_controller = true;
                }
                if depth <= 0 {
                    break;
                }
            }
            if has_controller {
                continue;
            }
            // 锚在 struct 名（`struct MyDialog {` 里的 `MyDialog`，2:7）。
            let Some(name_relative) = declaration.find(&name) else {
                continue;
            };
            let _ = open;
            found.push((
                // 参考侧的列比名字的 1-based 列小一（2:7 对 `struct MyDialog {`）。
                starts[index + 1] + name_relative.saturating_sub(1),
                "ERROR",
                "10905211",
                "The '@CustomDialog' decorated custom component must contain a property of the CustomDialogController type.".to_string(),
            ));
        }
        found
    }
}

/// `build()` 体里只允许 UI 组件语法：`try`、`let`/`const`/`var`、`for`、`while`、`switch`
/// 等语句一律报 `Only UI component syntax can be written here.`，锚在语句起点
/// （`fixtures/ui-build-try`、`fixtures/ui-build-let`、`fixtures/ui-build-switch`、
/// `fixtures/ui-build-arrow`，均为 7:7）。
pub(in crate::build::stage::ets_checker) struct BuildBodySyntax;

impl ArktsRule for BuildBodySyntax {
    fn id(&self) -> &'static str {
        "ui-build-only-component-syntax"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        const STATEMENTS: [&str; 7] = [
            "try {", "let ", "const ", "var ", "for ", "while ", "switch ",
        ];
        let mut inside_build = false;
        let mut depth = 0i32;
        let mut arrow_depth: Option<i32> = None;
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("build()") {
                inside_build = true;
                depth = 0;
                continue;
            }
            if !inside_build {
                continue;
            }
            // `this.x = …;`：参考侧报 `'<语句>' does not meet UI component syntax.`
            // （`fixtures/ui-build-assign` 的 9:7），消息里带整条语句。回调里的赋值不算
            // （`fixtures/type-assign-return-element` 的 `.onClick(() => { this.label = 1; })`）。
            if let Some(mark) = arrow_depth {
                if depth < mark {
                    arrow_depth = None;
                }
            }
            if trimmed.contains("=> {") && arrow_depth.is_none() {
                // Record the depth *after* this line's braces: the guard below runs at the top of
                // the next line, where `depth` already counts the brace this line opened. Recording
                // the depth before it closed the guard one line early, so the statements inside a
                // callback that follows another callback were judged as UI body
                // (`const next = …` inside `.onActionUpdate(… => { … })`).
                let opened = trimmed.matches('{').count() as i32;
                let closed = trimmed.matches('}').count() as i32;
                arrow_depth = Some(depth + opened - closed);
            }
            if arrow_depth.is_none()
                && trimmed.starts_with("this.")
                && trimmed.contains('=')
                && trimmed.ends_with(';')
            {
                let indent = line.len() - trimmed.len();
                found.push((
                    this_line + indent,
                    "ERROR",
                    "10905204",
                    format!("'{trimmed}' does not meet UI component syntax."),
                ));
            }
            if let Some(rest) = STATEMENTS
                .iter()
                .find_map(|needle| trimmed.strip_prefix(needle).map(|_| *needle))
            {
                if trace::Switch::UiBodyTrace.on() {
                    eprintln!(
                        "[ui-body] depth={depth} arrow={arrow_depth:?} line={this_line} {trimmed}"
                    );
                }
                // `if` 是允许的控制流（`fixtures/ui-build-if` 的参考侧 exit=0），不在表里。
                let indent = line.len() - trimmed.len();
                let _ = rest;
                // A callback body is ordinary code, not UI syntax: `.onActionUpdate((event) => {
                // const next = … })` is legal, and judging it here failed on every gesture
                // callback that declared a local.
                if arrow_depth.is_none() {
                    found.push((
                        this_line + indent,
                        "ERROR",
                        "10905209",
                        "Only UI component syntax can be written here.".to_string(),
                    ));
                }
            }
            depth += line.matches('{').count() as i32;
            depth -= line.matches('}').count() as i32;
            if depth <= 0 && line.contains('}') {
                inside_build = false;
            }
        }
        found
    }
}

/// `struct` 没有 `build` 方法：参考侧报
/// `The struct '<S>' must have at least and at most one 'build' method.`，锚在 struct 名
/// （`fixtures/ui-struct-without-component` 的 2:8）。这里只看「一个都没有」的情形，
/// 「多于一个」由 `10905103` 回答。
pub(in crate::build::stage::ets_checker) struct StructWithoutBuild;

impl ArktsRule for StructWithoutBuild {
    fn id(&self) -> &'static str {
        "ui-struct-without-build"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut pending_struct: Option<(usize, String)> = None;
        let mut depth = 0i32;
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed
                .strip_prefix("struct ")
                .or_else(|| trimmed.strip_prefix("export struct "))
            {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    let indent = line.len() - trimmed.len();
                    let at = this_line + indent + (trimmed.len() - rest.len());
                    pending_struct = Some((at, name));
                    // `struct X {` 自己的 `{` 计入，否则体内一块 `{ … }` 闭合就会被当成 struct 结束。
                    depth = 1;
                }
                continue;
            }
            let Some((at, name)) = &pending_struct else {
                continue;
            };
            // 带参数的 `build(value: number)` 也算有 build 方法
            // （`fixtures/ui-build-parameter` 的参考侧另有它自己的诊断）。
            if trimmed.starts_with("build(") {
                pending_struct = None;
                continue;
            }
            depth += line.matches('{').count() as i32;
            depth -= line.matches('}').count() as i32;
            if depth <= 0 && line.contains('}') {
                found.push((
                    *at,
                    "ERROR",
                    "10905103",
                    format!(
                        "The struct '{name}' must have at least and at most one 'build' method."
                    ),
                ));
                pending_struct = None;
            }
        }
        found
    }
}

/// `declare global` 体里声明的类型在外部按类型用：参考侧报 `Cannot find name '<n>'.`
/// （`fixtures/ts-declare-global` 的 8:22）。
pub(in crate::build::stage::ets_checker) struct DeclareGlobalNames;

impl ArktsRule for DeclareGlobalNames {
    fn id(&self) -> &'static str {
        "ts-declare-global"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut declared: Vec<String> = Vec::new();
        let mut inside = false;
        let mut depth = 0i32;
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("declare global") {
                inside = true;
                depth = 0;
                continue;
            }
            if !inside {
                continue;
            }
            let body = trimmed
                .strip_prefix("interface ")
                .or_else(|| trimmed.strip_prefix("class "))
                .or_else(|| trimmed.strip_prefix("type "));
            if let Some(rest) = body {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    declared.push(name);
                }
            }
            depth += line.matches('{').count() as i32;
            depth -= line.matches('}').count() as i32;
            if depth <= 0 && line.contains('}') {
                inside = false;
            }
        }
        if !declared.is_empty() {
            let mut skip_block = false;
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("declare global") {
                    skip_block = true;
                    continue;
                }
                if skip_block {
                    if trimmed == "}" {
                        skip_block = false;
                    }
                    continue;
                }
                for name in &declared {
                    let mut from = 0usize;
                    while let Some(at) = trimmed[from..].find(name.as_str()) {
                        let start = from + at;
                        from = start + name.len();
                        let before_ok = !trimmed[..start]
                            .chars()
                            .next_back()
                            .is_some_and(|c| c.is_alphanumeric() || c == '_');
                        let after_ok = !trimmed[start + name.len()..]
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_alphanumeric() || c == '_');
                        if !before_ok || !after_ok {
                            continue;
                        }
                        let before = trimmed[..start].trim_end();
                        if !(before.ends_with('(')
                            || before.ends_with(':')
                            || before.ends_with('<'))
                        {
                            continue;
                        }
                        let indent = line.len() - trimmed.len();
                        found.push((
                            this_line + indent + start,
                            "ERROR",
                            "10505001",
                            format!("Cannot find name '{name}'."),
                        ));
                    }
                }
            }
        }
        found
    }
}

/// `build` 带参数：参考侧两条都锚在方法名，第一条带上「函数类型不可赋值」的后缀
/// （`fixtures/ui-build-parameter` 的 5:3）。
pub(in crate::build::stage::ets_checker) struct BuildWithParameters;

impl ArktsRule for BuildWithParameters {
    fn id(&self) -> &'static str {
        "ts-build-with-parameters"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut struct_name = String::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("struct ") {
                struct_name = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
            }
            if !trimmed.starts_with("build(") {
                continue;
            }
            let Some(close) = trimmed.find(')') else {
                continue;
            };
            let args = trimmed[6..close].trim();
            if args.is_empty() || struct_name.is_empty() {
                continue;
            }
            let name = struct_name.clone();
            let at = this_line + (line.len() - trimmed.len());
            found.push((at, "ERROR", "10505001", trace_rule("L2213", format!(
                    "Property 'build' in type '{name}' is not assignable to the same property in base type 'CustomComponent'. Type '({args}) => void' is not assignable to type '() => void'."
                ))));
            found.push((
                at,
                "ERROR",
                "10905106",
                "The 'build' method can not have arguments.".to_string(),
            ));
        }
        found
    }
}
