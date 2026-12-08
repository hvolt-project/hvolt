// `ts-*` rules: the reference's tsc-side diagnostics (it prints no ArkTS rule name, so
// `id()` borrows the fixture slug). Text scans over `ctx.source`.

use super::super::{trace_rule, ArktsRule, CheckCtx};
use crate::build::compile::ets_source_map::LineIndex;
use crate::build::stage::trace;

/// 带标签模板调用：第一个形参是 `string[]` 时，参考侧报
/// `Argument of type 'TemplateStringsArray' is not assignable to parameter of type 'string[]'.`
/// （无位置，`fixtures/ts-tagged-template`）。参考侧不印规则名，所以 `id` 用 fixture 的 slug。
pub(in crate::build::stage::ets_checker) struct TaggedTemplate;

impl ArktsRule for TaggedTemplate {
    fn id(&self) -> &'static str {
        "ts-tagged-template"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        // 函数名 → 第一个形参是否 `string[]`
        let mut takes_strings: std::collections::HashSet<String> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix("function ") else {
                continue;
            };
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let Some(open) = rest.find('(') else {
                continue;
            };
            let Some(close) = rest[open..].find(')') else {
                continue;
            };
            let params = &rest[open + 1..open + close];
            let first = params.split(',').next().unwrap_or("").trim();
            if first.ends_with(": string[]") {
                takes_strings.insert(name);
            }
        }
        if !takes_strings.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                for name in &takes_strings {
                    let needle = format!("{name}`");
                    let Some(at) = trimmed.find(&needle) else {
                        continue;
                    };
                    // 锚在反引号（`fixtures/ts-tagged-template` 的 7:13）。
                    let indent = line.len() - trimmed.len();
                    found.push((
                        this_line + indent + at + name.len(),
                        "ERROR",
                        "10505001",
                        "Argument of type 'TemplateStringsArray' is not assignable to parameter of type 'string[]'. Type 'TemplateStringsArray' is missing the following properties from type 'string[]': pop, push, reverse, shift, and 6 more."
                            .to_string(),
                    ));
                }
            }
        }
        found
    }
}

/// 实例化 `abstract class`：参考侧报 `Cannot create an instance of an abstract class.`，
/// 锚在 `new`（`fixtures/ts-abstract-instantiate` 的 7:10）。同样是 tsc 侧、无规则名。
pub(in crate::build::stage::ets_checker) struct AbstractInstantiate;

impl ArktsRule for AbstractInstantiate {
    fn id(&self) -> &'static str {
        "ts-abstract-instantiate"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut abstract_classes: std::collections::HashSet<String> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let rest = trimmed
                .strip_prefix("export ")
                .unwrap_or(trimmed)
                .strip_prefix("abstract class ");
            let Some(rest) = rest else { continue };
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                abstract_classes.insert(name);
            }
        }
        if !abstract_classes.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("abstract class ") {
                    continue;
                }
                for name in &abstract_classes {
                    let needle = format!("new {name}(");
                    let Some(at) = trimmed.find(&needle) else {
                        continue;
                    };
                    let indent = line.len() - trimmed.len();
                    found.push((
                        this_line + indent + at,
                        "ERROR",
                        "10505001",
                        "Cannot create an instance of an abstract class.".to_string(),
                    ));
                }
            }
        }
        found
    }
}

/// 同一个 struct 里定义两次 `build`：参考侧对每个定义报
/// `Duplicate function implementation.`，锚在方法名
/// （`fixtures/ui-build-duplicate` 的 5:3、11:3）。
pub(in crate::build::stage::ets_checker) struct DuplicateBuild;

impl ArktsRule for DuplicateBuild {
    fn id(&self) -> &'static str {
        "ts-duplicate-function-implementation"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut depth = 0i32;
        let mut struct_depth: Option<i32> = None;
        let mut builds: Vec<usize> = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            if trimmed.starts_with("struct ") || trimmed.starts_with("export struct ") {
                struct_depth = Some(depth + 1);
                builds.clear();
            }
            if struct_depth.is_some() && trimmed.starts_with("build(") {
                builds.push(this_line + indent);
            }
            depth += line.matches('{').count() as i32;
            depth -= line.matches('}').count() as i32;
            if let Some(inner) = struct_depth {
                if depth < inner {
                    if builds.len() > 1 {
                        for at in &builds {
                            found.push((
                                *at,
                                "ERROR",
                                "10505001",
                                "Duplicate function implementation.".to_string(),
                            ));
                        }
                    }
                    struct_depth = None;
                    builds.clear();
                }
            }
            if depth < 0 {
                depth = 0;
            }
        }
        found
    }
}

/// `require("./x")`：CommonJS 的 `require` 在 ArkTS 里没有声明，参考侧报
/// `Cannot find name 'require'. Did you mean 'Require'?`，锚在 `require`（5:18）。
pub(in crate::build::stage::ets_checker) struct NoRequireCall;

impl ArktsRule for NoRequireCall {
    fn id(&self) -> &'static str {
        "ts-cannot-find-name-require"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let Some(position) = line.find("require(") else {
                continue;
            };
            // 声明行与注释不算调用。
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") || trimmed.starts_with("import ") {
                continue;
            }
            found.push((
                this_line + position,
                "ERROR",
                "10505001",
                "Cannot find name 'require'. Did you mean 'Require'?".to_string(),
            ));
            // `const required = require("./x")`：绑定没有类型注解，推导结果是 `any`，
            // 参考侧在名字上报 `arkts-no-any-unknown`（同一 fixture 的 5:7）。
            if let Some(rest) = trimmed.strip_prefix("const ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                let after = &rest[name.len()..];
                if !name.is_empty() && after.trim_start().starts_with('=') {
                    found.push((
                        this_line + (line.len() - trimmed.len()) + "const ".len(),
                        "ERROR",
                        "10605008",
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    ));
                }
            }
        }
        found
    }
}

/// `@Styles` 装饰的函数带参数：参考侧报
/// `'@Styles' decorated functions and methods cannot have arguments.`，锚在 `@Styles`
/// （`fixtures/ui-styles-with-argument` 的 6:1）。
pub(in crate::build::stage::ets_checker) struct NoStylesArguments;

impl ArktsRule for NoStylesArguments {
    fn id(&self) -> &'static str {
        "ts-styles-no-arguments"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut lines = ctx.line_index.lines().peekable();
        while let Some((this_line, line)) = lines.next() {
            if line.trim() != "@Styles" {
                continue;
            }
            let Some(next) = lines.peek() else {
                continue;
            };
            let trimmed = next.1.trim_start();
            let Some(rest) = trimmed.strip_prefix("function ") else {
                continue;
            };
            let Some(open) = rest.find('(') else {
                continue;
            };
            let Some(close) = rest[open..].find(')') else {
                continue;
            };
            if rest[open + 1..open + close].trim().is_empty() {
                continue;
            }
            found.push((
                this_line + (line.len() - line.trim_start().len()),
                "ERROR",
                "10905110",
                "'@Styles' decorated functions and methods cannot have arguments.".to_string(),
            ));
        }
        found
    }
}

/// 泛型约束被实参违反：参考侧报
/// `Argument of type '<arg>' is not assignable to parameter of type '<constraint>'.`
/// （`fixtures/ts-generic-constraint` 的 11:15）。
pub(in crate::build::stage::ets_checker) struct GenericConstraint;

impl ArktsRule for GenericConstraint {
    fn id(&self) -> &'static str {
        "ts-generic-constraint"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        // 函数名 → (泛型参数 → 约束)
        let mut generics: std::collections::HashMap<String, (String, String)> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix("function ") else {
                continue;
            };
            let Some(generic_at) = rest.find('<') else {
                continue;
            };
            let name: String = rest[..generic_at]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let Some(extends_at) = rest[generic_at..].find(" extends ") else {
                continue;
            };
            let param: String = rest[generic_at + 1..generic_at + extends_at]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let constraint: String = rest[generic_at + extends_at + " extends ".len()..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() && !param.is_empty() && !constraint.is_empty() {
                generics.insert(name, (param, constraint));
            }
        }
        if !generics.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("function ") {
                    continue;
                }
                for (name, (_, constraint)) in &generics {
                    let Some(at) = trimmed.find(&format!("{name}(")) else {
                        continue;
                    };
                    let open = at + name.len();
                    let args: String = trimmed[open + 1..]
                        .chars()
                        .take_while(|c| *c != ')')
                        .collect();
                    let first = args.split(',').next().unwrap_or("").trim();
                    let arg_type = if first.parse::<f64>().is_ok() {
                        "number"
                    } else if first.starts_with('"') || first.starts_with('\'') {
                        "string"
                    } else if first == "true" || first == "false" {
                        "boolean"
                    } else {
                        continue;
                    };
                    let indent = line.len() - trimmed.len();
                    let arg_offset =
                        this_line + indent + open + 1 + (args.len() - args.trim_start().len());
                    found.push((
                            arg_offset,
                            "ERROR",
                            "10505001",
                            format!(
                            "Argument of type '{arg_type}' is not assignable to parameter of type '{constraint}'."
                            ),
                        ));
                }
            }
        }
        found
    }
}

/// `import … from "…​.ts"`：参考侧报
/// `An import path cannot end with a '.ts' extension. Consider importing '…​.js' instead.`，
/// 锚在说明符（`fixtures/import-ts-extension` 的 2:21）。
pub(in crate::build::stage::ets_checker) struct ImportTsExtension;

impl ArktsRule for ImportTsExtension {
    fn id(&self) -> &'static str {
        "ts-import-ts-extension"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("import ") && !trimmed.starts_with("export ") {
                continue;
            }
            let Some(from_at) = trimmed.find("from ") else {
                continue;
            };
            let Some(quote_at) = trimmed[from_at..].find(['"', '\'']) else {
                continue;
            };
            let spec_start = from_at + quote_at + 1;
            let specifier: String = trimmed[spec_start..]
                .chars()
                .take_while(|c| *c != '"' && *c != '\'')
                .collect();
            let Some(stem) = specifier.strip_suffix(".ts") else {
                continue;
            };
            let indent = line.len() - trimmed.len();
            found.push((
                    this_line + indent + spec_start.saturating_sub(1),
                    "ERROR",
                    "10505001",
                    format!(
                    "An import path cannot end with a '.ts' extension. Consider importing '{stem}.js' instead."
                    ),
                ));
        }
        found
    }
}

/// SDK 里标了 `@deprecated` / `@throws` 的接口：参考侧对调用点打两条 WARN
/// （`fixtures/ts-component-info-member` 的 5:31）。表里只有实测过的条目。
pub(in crate::build::stage::ets_checker) struct SdkDeprecatedCall;

impl ArktsRule for SdkDeprecatedCall {
    fn id(&self) -> &'static str {
        "ts-sdk-deprecated"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        const SDK_WARNINGS: [(&str, &str, &str); 3] = [
            (
                "componentUtils.getRectangleById",
                "getRectangleById",
                "'getRectangleById' has been deprecated.",
            ),
            (
                "componentUtils.getRectangleById",
                "getRectangleById",
                "Function may throw exceptions. Special handling is required.",
            ),
            (
                "= getContext(",
                "getContext",
                "'getContext' has been deprecated.",
            ),
        ];
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            for (needle, name, message) in SDK_WARNINGS {
                let Some(at) = trimmed.find(needle) else {
                    continue;
                };
                let name_at = at + needle.rfind(name).unwrap_or(0);
                let indent = line.len() - trimmed.len();
                found.push((
                    this_line + indent + name_at,
                    "WARN",
                    "-",
                    message.to_string(),
                ));
            }
        }
        found
    }
}

/// `new C(…)` 的实参个数与 `constructor` 不符：参考侧报
/// `Expected N arguments, but got M.`，锚在多余的那个实参
/// （`fixtures/ts-ctor-arity` 的 13:26）。
pub(in crate::build::stage::ets_checker) struct ConstructorArity;

impl ArktsRule for ConstructorArity {
    fn id(&self) -> &'static str {
        "ts-ctor-arity"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        // 类名 → constructor 参数个数
        let mut ctor_arity: std::collections::HashMap<String, (usize, usize)> = Default::default();
        let mut current_class: Option<String> = None;
        let lines: Vec<&str> = ctx.line_index.lines().map(|(_, line)| line).collect();
        let mut index = 0usize;
        while index < lines.len() {
            let line = lines[index];
            let trimmed = line.trim_start();
            let declares_class =
                trimmed.starts_with("class ") || trimmed.starts_with("export class ");
            if declares_class {
                let name: String = trimmed
                    .trim_start_matches("export ")
                    .trim_start_matches("class ")
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                current_class = Some(name);
                index += 1;
                continue;
            }
            if trimmed == "}" {
                current_class = None;
                index += 1;
                continue;
            }
            let Some(rest) = trimmed.strip_prefix("constructor(") else {
                index += 1;
                continue;
            };
            // The parameter list may be written across lines: the name, then the parameters on
            // following lines, then the body brace. Reading only the constructor's own line
            // recorded arity (0, 0) and reported every such construction as passing one argument
            // too many.
            let mut collected = String::from(rest);
            while !collected.contains(')') && index + 1 < lines.len() {
                index += 1;
                collected.push(' ');
                collected.push_str(lines[index].trim());
            }
            let Some(inner) = collected.split(')').next() else {
                index += 1;
                continue;
            };
            index += 1;
            // 带默认值（`a: T = …`）或可选（`a?: T`）的形参不是必须传的：参考侧对
            // `new Address("172.19.0.1", 1)` 不报，虽然 `Address` 的构造函数有三个形参
            // （`fixtures/common-vpn-service` 的 40:22、111:34）。
            let parts: Vec<&str> = if inner.trim().is_empty() {
                Vec::new()
            } else {
                inner.split(',').collect()
            };
            let minimum = parts
                .iter()
                .filter(|part| {
                    let part = part.trim();
                    !(part.contains('=') || part.contains("?:"))
                })
                .count();
            let maximum = parts.len();
            if let Some(name) = &current_class {
                ctor_arity.insert(name.clone(), (minimum, maximum));
            }
        }
        if !ctor_arity.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let mut from = 0usize;
                while let Some(at) = line[from..].find("new ") {
                    let start = from + at;
                    from = start + "new ".len();
                    let class_name: String = line[from..]
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    let Some((minimum, maximum)) = ctor_arity.get(&class_name).copied() else {
                        continue;
                    };
                    let Some(open) = line[from..].find('(') else {
                        continue;
                    };
                    let open_at = from + open;
                    let Some(close) = line[open_at..].find(')') else {
                        continue;
                    };
                    let inner = &line[open_at + 1..open_at + close];
                    let given = if inner.trim().is_empty() {
                        0
                    } else {
                        inner.split(',').count()
                    };
                    if given >= minimum && given <= maximum {
                        continue;
                    }
                    let anchor = if given > maximum {
                        // 多余实参里的第一个
                        let mut cursor = open_at + 1;
                        let mut seen = 0usize;
                        let mut depth = 0i32;
                        for (index, byte) in inner.bytes().enumerate() {
                            match byte {
                                b'(' | b'[' | b'{' => depth += 1,
                                b')' | b']' | b'}' => depth -= 1,
                                b',' if depth == 0 => {
                                    seen += 1;
                                    if seen == maximum {
                                        cursor = open_at + 1 + index + 1;
                                        while line[cursor..].starts_with(' ') {
                                            cursor += 1;
                                        }
                                        break;
                                    }
                                }
                                _ => {}
                            }
                        }
                        cursor
                    } else {
                        start
                    };
                    found.push((
                        this_line + anchor,
                        "ERROR",
                        "10505001",
                        format!("Expected {maximum} arguments, but got {given}."),
                    ));
                }
            }
        }
        found
    }
}

/// A V1 state decorator on a function-typed field: the reference refuses it outright
/// (`The V1 decorator '@State' cannot be applied to a Function-type variable 'handler'.`,
/// 10905363, anchored on the decorator name — no fixture coverage yet).
pub(in crate::build::stage::ets_checker) struct FunctionTypedV1Field;

impl ArktsRule for FunctionTypedV1Field {
    fn id(&self) -> &'static str {
        "ts-v1-function-field-decorator"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix('@') else {
                continue;
            };
            let decorator: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !crate::build::stage::utils::V1_FIELD_DECORATORS.contains(&decorator.as_str()) {
                continue;
            }
            let after = &rest[decorator.len()..];
            if !after.starts_with([' ', '\t']) {
                continue;
            }
            // `name: <function type>` — either an arrow type or the `Function` name.
            let Some(colon) = after.find(':') else {
                continue;
            };
            let name = after[..colon].trim();
            if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let ty = after[colon + 1..].trim_start();
            let function_type = ty.starts_with("(")
                || ty.starts_with("Function")
                || ty
                    .split(|c: char| c.is_whitespace() || c == ';')
                    .next()
                    .is_some_and(|t| t == "Function");
            if !function_type {
                continue;
            }
            found.push((
                this_line + (line.len() - trimmed.len()),
                "ERROR",
                "10905363",
                format!(
                    "The V1 decorator '@{decorator}' cannot be applied to a Function-type variable '{name}'."
                ),
            ));
        }
        found
    }
}

/// `@Builder` 方法体里写了 `return <值>`：参考侧报
/// `Only UI component syntax can be written here.`，锚在 `return`
/// （同一 fixture 的 15:5）。
pub(in crate::build::stage::ets_checker) struct BuilderBodyReturn;

impl ArktsRule for BuilderBodyReturn {
    fn id(&self) -> &'static str {
        "ts-builder-body-return"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut in_builder = false;
        let mut depth = 0i32;
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if trimmed == "@Builder" {
                in_builder = true;
                depth = 0;
                continue;
            }
            if !in_builder {
                continue;
            }
            depth += line.matches('{').count() as i32;
            depth -= line.matches('}').count() as i32;
            if depth < 0 {
                in_builder = false;
                continue;
            }
            // `@Builder` 的函数体到闭合 `}` 就结束了：不回位的话，文件里后面那个普通
            // 函数（`fixtures/declaration-comments` 的 `plainHelper`）与方法
            // （`fixtures/v2-builder-method` 的 `tail`）里的 `return` 都会被当成写在
            // builder 体内。
            if depth == 0 && trimmed.starts_with('}') {
                in_builder = false;
                continue;
            }
            if let Some(position) = trimmed.strip_prefix("return ") {
                if position.trim().is_empty() {
                    continue;
                }
                if depth <= 1 {
                    found.push((
                        this_line + (line.len() - trimmed.len()),
                        "ERROR",
                        "10905209",
                        "Only UI component syntax can be written here.".to_string(),
                    ));
                }
            }
        }
        found
    }
}

/// `delete x.<prop>` 且 `<prop>` 在某个 interface 里非可选：参考侧另报
/// `The operand of a 'delete' operator must be optional.`，锚在操作数起点
/// （`fixtures/arkts-delete-nonoptional` 的 7:10）。
pub(in crate::build::stage::ets_checker) struct DeleteNonOptional;

impl ArktsRule for DeleteNonOptional {
    fn id(&self) -> &'static str {
        "ts-delete-non-optional"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        // interface 名 → 必需成员集合
        let mut required: std::collections::HashSet<String> = Default::default();
        let mut inside = false;
        let mut depth = 0i32;
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("interface ") {
                inside = true;
                depth = 0;
            }
            if inside {
                let mut from = 0usize;
                while let Some(at) = line[from..].find(':') {
                    let start = from + at;
                    from = start + 1;
                    let prop: String = line[..start]
                        .trim_end()
                        .chars()
                        .rev()
                        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    if prop.is_empty() || prop.contains('?') {
                        continue;
                    }
                    let declared: String = line[start + 1..]
                        .chars()
                        .take_while(|c| *c != ';' && *c != ',' && *c != '}')
                        .collect();
                    if !declared.trim().is_empty() {
                        required.insert(prop);
                    }
                }
                depth += line.matches('{').count() as i32;
                depth -= line.matches('}').count() as i32;
                if depth <= 0 && line.contains('}') {
                    inside = false;
                }
            }
        }
        if !required.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                let Some(rest) = trimmed.strip_prefix("delete ") else {
                    continue;
                };
                let Some(dot) = rest.find('.') else {
                    continue;
                };
                let prop: String = rest[dot + 1..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if prop.is_empty() || !required.contains(&prop) {
                    continue;
                }
                let indent = line.len() - trimmed.len();
                found.push((
                    this_line + indent + "delete ".len(),
                    "ERROR",
                    "10605999",
                    "The operand of a 'delete' operator must be optional.".to_string(),
                ));
            }
        }
        found
    }
}

/// 非抽象子类未实现父类的抽象方法：参考侧报
/// `Non-abstract class '<C>' does not implement inherited abstract member '<m>' from class
/// '<B>'.`，锚在子类名（`fixtures/ts-abstract-missing` 的 6:7）。
pub(in crate::build::stage::ets_checker) struct AbstractMemberMissing;

impl ArktsRule for AbstractMemberMissing {
    fn id(&self) -> &'static str {
        "ts-abstract-missing"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        // 类名 → (是否 abstract, abstract 方法名)
        let mut abstract_methods: std::collections::HashMap<String, Vec<String>> =
            Default::default();
        let mut is_abstract: std::collections::HashSet<String> = Default::default();
        let mut current: Option<String> = None;
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let head = trimmed.strip_prefix("export ").unwrap_or(trimmed);
            if let Some(rest) = head.strip_prefix("abstract class ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    is_abstract.insert(name.clone());
                    abstract_methods.entry(name.clone()).or_default();
                    current = Some(name);
                }
                continue;
            }
            if let Some(rest) = head.strip_prefix("class ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    current = Some(name);
                }
                continue;
            }
            if let Some(name) = &current {
                if let Some(rest) = trimmed.strip_prefix("abstract ") {
                    let method: String = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if !method.is_empty() {
                        if let Some(list) = abstract_methods.get_mut(name) {
                            list.push(method);
                        }
                    }
                }
                if trimmed == "}" {
                    current = None;
                }
            }
        }
        if !abstract_methods.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                let head = trimmed.strip_prefix("export ").unwrap_or(trimmed);
                let Some(rest) = head.strip_prefix("class ") else {
                    continue;
                };
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if is_abstract.contains(&name) {
                    continue;
                }
                let Some(at) = rest.find(" extends ") else {
                    continue;
                };
                let parent: String = rest[at + " extends ".len()..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                let Some(required) = abstract_methods.get(&parent) else {
                    continue;
                };
                if required.is_empty() {
                    continue;
                }
                // 检查子类体本身，不看全文件：父类的 `abstract read(): number;` 里也有 `read()`。
                let mut body = String::new();
                let mut depth = 0i32;
                let mut inside = false;
                for body_line in ctx.source[this_line..].lines().skip(1) {
                    if !inside && body_line.trim_start().starts_with('}') {
                        break;
                    }
                    inside = true;
                    body.push_str(body_line);
                    body.push('\n');
                    depth += body_line.matches('{').count() as i32;
                    depth -= body_line.matches('}').count() as i32;
                    if depth <= 0 && body_line.contains('}') {
                        break;
                    }
                }
                let Some(missing) = required
                    .iter()
                    .find(|method| !body.contains(&format!("{method}(")))
                else {
                    continue;
                };
                let indent = line.len() - trimmed.len();
                let name_at = indent + line[indent..].find(&name).unwrap_or(0);
                found.push((this_line + name_at, "ERROR", "10505001", format!(
                        "Non-abstract class '{name}' does not implement inherited abstract member '{missing}' from class '{parent}'."
                    )));
            }
        }
        found
    }
}

/// 给 `readonly` 字段赋值：参考侧报
/// `Cannot assign to '<name>' because it is a read-only property.`，锚在字段名
/// （`fixtures/ts-readonly-assign` 的 7:9）。
pub(in crate::build::stage::ets_checker) struct ReadonlyAssign;

impl ArktsRule for ReadonlyAssign {
    fn id(&self) -> &'static str {
        "ts-readonly-assign"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut readonly_names: std::collections::HashSet<String> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix("readonly ") else {
                continue;
            };
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if !name.is_empty() {
                readonly_names.insert(name);
            }
        }
        if !readonly_names.is_empty() {
            // Assigning a `readonly` field inside the constructor that initializes it is what the
            // language allows; only a write anywhere else is the error. A text scan has no scope,
            // so the constructor bodies are located once and skipped by offset.
            let constructors = constructor_bodies(ctx.source);
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("readonly ") || trimmed.starts_with("//") {
                    continue;
                }
                if constructors
                    .iter()
                    .any(|(start, end)| this_line >= *start && this_line < *end)
                {
                    continue;
                }
                if trace::Switch::ReadonlyTrace.on() {
                    eprintln!(
                        "[readonly] line={this_line} constructors={constructors:?} {trimmed}"
                    );
                }
                let Some(eq) = trimmed.find('=') else {
                    continue;
                };
                let head = trimmed[..eq].trim_end();
                if head.ends_with("==")
                    || head.ends_with('!')
                    || head.ends_with('>')
                    || head.ends_with('<')
                {
                    continue;
                }
                // `x === y` and `x => y` are not writes. Without this, the first `=` of a
                // comparison was read as an assignment and every `this.a?.field === …` was
                // reported as writing a `readonly` field.
                if trimmed[eq + 1..].starts_with(['=', '>']) {
                    continue;
                }
                let Some(dot) = head.rfind('.') else {
                    continue;
                };
                let prop: String = head[dot + 1..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                if !readonly_names.contains(&prop) {
                    continue;
                }
                let indent = line.len() - trimmed.len();
                found.push((
                    this_line + indent + dot + 1,
                    "ERROR",
                    "10505001",
                    trace_rule(
                        "L4863",
                        format!("Cannot assign to '{prop}' because it is a read-only property."),
                    ),
                ));
            }
        }
        found
    }
}

/// `const x: T = null;`：参考侧报
/// `Type 'null' is not assignable to type 'T'.`，锚在声明名
/// （`fixtures/ts-null-assign` 的 3:9）。
pub(in crate::build::stage::ets_checker) struct NullAssign;

impl ArktsRule for NullAssign {
    fn id(&self) -> &'static str {
        "ts-null-assign"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("const ") && !trimmed.starts_with("let ") {
                continue;
            }
            let Some(colon) = trimmed.find(':') else {
                continue;
            };
            let Some(eq) = trimmed.find('=') else {
                continue;
            };
            if colon > eq {
                continue;
            }
            let value = trimmed[eq + 1..].trim();
            let literal = if value == "null;" {
                "null"
            } else if value == "undefined;" {
                "undefined"
            } else {
                continue;
            };
            let declared = trimmed[colon + 1..eq].trim();
            if declared.is_empty() || declared == "any" {
                continue;
            }
            // A union that names the literal admits it: `let best: RefEntry | undefined =
            // undefined` is ordinary TypeScript, and judging the annotation without reading it
            // reported every such initialisation.
            if declared.split('|').any(|part| part.trim() == literal) {
                continue;
            }
            let indent = line.len() - trimmed.len();
            let name_start = trimmed[..colon]
                .rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .map(|index| index + 1)
                .unwrap_or(0);
            found.push((
                this_line + indent + name_start,
                "ERROR",
                "10605999",
                trace_rule(
                    "L4988",
                    format!("Type '{literal}' is not assignable to type '{declared}'."),
                ),
            ));
        }
        found
    }
}

/// `return undefined;` 在有返回类型的函数里：参考侧报
/// `Type 'undefined' is not assignable to type 'T'.`，锚在 `return`
/// （`fixtures/ts-undefined-return` 的 3:3）。
pub(in crate::build::stage::ets_checker) struct UndefinedReturn;

impl ArktsRule for UndefinedReturn {
    fn id(&self) -> &'static str {
        "ts-undefined-return"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut current_return: Option<String> = None;
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("function ") {
                current_return = rest
                    .find(": ")
                    .and_then(|at| rest[at + 2..].split('{').next())
                    .map(|ty| ty.trim().to_string())
                    .filter(|ty| !ty.is_empty() && ty != "void" && ty != "any");
                continue;
            }
            if trimmed == "}" {
                current_return = None;
                continue;
            }
            if trimmed != "return undefined;" {
                continue;
            }
            let Some(declared) = &current_return else {
                continue;
            };
            let indent = line.len() - trimmed.len();
            found.push((
                this_line + indent,
                "ERROR",
                "10605999",
                trace_rule(
                    "L5026",
                    format!("Type 'undefined' is not assignable to type '{declared}'."),
                ),
            ));
        }
        found
    }
}

/// `componentUtils.getRectangleById(…)` 的返回值是 `ComponentInfo`，成员固定
/// （SDK `@ohos.arkui.componentUtils.d.ts` 的 `interface ComponentInfo`）。取不存在的成员
/// 时参考侧报 `Property '<name>' does not exist on type 'ComponentInfo'.`，锚在该成员
/// （`fixtures/ts-component-info-member` 的 6:15）。
pub(in crate::build::stage::ets_checker) struct ComponentInfoMember;

impl ArktsRule for ComponentInfoMember {
    fn id(&self) -> &'static str {
        "ts-component-info-member"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        const COMPONENT_INFO: [&str; 8] = [
            "size",
            "localOffset",
            "windowOffset",
            "screenOffset",
            "translate",
            "scale",
            "rotate",
            "transform",
        ];
        // 变量名 → 类型名（只认 `const x = componentUtils.<fn>(…)` 这一种来源）。
        let mut typed: std::collections::HashMap<String, &'static str> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix("const ") else {
                continue;
            };
            let Some(eq) = rest.find('=') else {
                continue;
            };
            let name: String = rest[..eq]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if name.is_empty() {
                continue;
            }
            if rest[eq + 1..].contains("componentUtils.") {
                typed.insert(name, "ComponentInfo");
            }
        }
        if !typed.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("const ") || trimmed.starts_with("import ") {
                    continue;
                }
                for (variable, type_name) in &typed {
                    let Some(at) = trimmed.find(&format!("{variable}.")) else {
                        continue;
                    };
                    let dot = at + variable.len();
                    let member: String = trimmed[dot + 1..]
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if member.is_empty() || COMPONENT_INFO.contains(&member.as_str()) {
                        continue;
                    }
                    if *type_name != "ComponentInfo" {
                        continue;
                    }
                    let indent = line.len() - trimmed.len();
                    found.push((
                        this_line + indent + dot + 1,
                        "ERROR",
                        "10505001",
                        trace_rule(
                            "L5254",
                            format!("Property '{member}' does not exist on type 'ComponentInfo'."),
                        ),
                    ));
                }
            }
        }
        found
    }
}

/// `getContext()` 返回 `Context`，成员固定（SDK `application/Context.d.ts` 的
/// `class Context`）。取不存在的成员时参考侧报
/// `Property '<name>' does not exist on type 'Context'.`，锚在该成员
/// （`fixtures/ts-context-member` 的 4:14）。
pub(in crate::build::stage::ets_checker) struct ContextMember;

impl ArktsRule for ContextMember {
    fn id(&self) -> &'static str {
        "ts-context-member"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        const CONTEXT_MEMBERS: [&str; 14] = [
            "applicationInfo",
            "area",
            "bundleCodeDir",
            "cacheDir",
            "cloudFileDir",
            "databaseDir",
            "distributedFilesDir",
            "eventHub",
            "filesDir",
            "preferencesDir",
            "processName",
            "resourceDir",
            "resourceManager",
            "tempDir",
        ];
        let mut context_vars: std::collections::HashSet<String> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix("const ") else {
                continue;
            };
            let Some(eq) = rest.find('=') else {
                continue;
            };
            let name: String = rest[..eq]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if !name.is_empty() && rest[eq + 1..].contains("getContext(") {
                context_vars.insert(name);
            }
        }
        if !context_vars.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("const ") {
                    continue;
                }
                for variable in &context_vars {
                    let Some(at) = trimmed.find(&format!("{variable}.")) else {
                        continue;
                    };
                    let dot = at + variable.len();
                    let member: String = trimmed[dot + 1..]
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if member.is_empty() || CONTEXT_MEMBERS.contains(&member.as_str()) {
                        continue;
                    }
                    let indent = line.len() - trimmed.len();
                    found.push((
                        this_line + indent + dot + 1,
                        "ERROR",
                        "10505001",
                        trace_rule(
                            "L5366",
                            format!("Property '{member}' does not exist on type 'Context'."),
                        ),
                    ));
                }
            }
        }
        found
    }
}

/// `resourceManager.ResourceManager` 上的成员（SDK `@ohos.resourceManager.d.ts` 的
/// `interface ResourceManager`，实读抽取）。取不存在的成员时参考侧报
/// `Property '<name>' does not exist on type 'ResourceManager'.`
/// （`fixtures/ts-resource-manager-member` 的 7:14）。
pub(in crate::build::stage::ets_checker) struct ResourceManagerMember;

impl ArktsRule for ResourceManagerMember {
    fn id(&self) -> &'static str {
        "ts-resource-manager-member"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        const RM_MEMBERS: [&str; 23] = [
            "closeRawFileDescriptor",
            "getBoolean",
            "getBooleanByName",
            "getConfiguration",
            "getDeviceCapability",
            "getMedia",
            "getMediaByName",
            "getMediaContent",
            "getPluralString",
            "getPluralStringByName",
            "getPluralStringValue",
            "getRawFile",
            "getRawFileDescriptor",
            "getString",
            "getStringArray",
            "getStringArrayByName",
            "getStringArrayValue",
            "getStringByName",
            "getStringByNameSync",
            "getStringSync",
            "getStringValue",
            "releaseRawFileDescriptor",
            "getRawFd",
        ];
        let mut rm_vars: std::collections::HashSet<String> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix("const ") else {
                continue;
            };
            let Some(eq) = rest.find('=') else {
                continue;
            };
            let head = &rest[..eq];
            if !head.contains(": resourceManager.ResourceManager") {
                continue;
            }
            let name: String = head
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if !name.is_empty() {
                rm_vars.insert(name);
            }
        }
        if !rm_vars.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("const ") {
                    continue;
                }
                for variable in &rm_vars {
                    let Some(at) = trimmed.find(&format!("{variable}.")) else {
                        continue;
                    };
                    let dot = at + variable.len();
                    let member: String = trimmed[dot + 1..]
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if member.is_empty() || RM_MEMBERS.contains(&member.as_str()) {
                        continue;
                    }
                    let indent = line.len() - trimmed.len();
                    found.push((
                        this_line + indent + dot + 1,
                        "ERROR",
                        "10505001",
                        trace_rule(
                            "L5450",
                            format!(
                                "Property '{member}' does not exist on type 'ResourceManager'."
                            ),
                        ),
                    ));
                }
            }
        }
        found
    }
}

/// `new Object()` 的实例上读写未声明属性：参考侧报
/// `Property '<name>' does not exist on type 'Object'.`（10505001），锚在属性名；
/// 若该属性读取又落进无注解的 `const`，再报一条
/// `arkts-no-any-unknown`（10605008），锚在绑定名
/// （`fixtures/arkts-object-instance-prop` 的 3:13、4:7、4:30）。
pub(in crate::build::stage::ets_checker) struct ObjectInstanceProperty;

impl ArktsRule for ObjectInstanceProperty {
    fn id(&self) -> &'static str {
        "ts-object-instance-prop"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut object_locals: std::collections::HashSet<String> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("const ") {
                if let Some(eq) = rest.find('=') {
                    if !rest[..eq].contains(':') && rest[eq + 1..].trim().starts_with("new Object(")
                    {
                        object_locals.insert(rest[..eq].trim().to_string());
                    }
                }
            }
        }
        if !object_locals.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                let indent = line.len() - trimmed.len();
                for local in &object_locals {
                    let mut from = 0usize;
                    while let Some(at) = trimmed[from..].find(&format!("{local}.")) {
                        let dot_at = from + at + local.len();
                        from = dot_at + 1;
                        let property: String = trimmed[dot_at + 1..]
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                            .collect();
                        if property.is_empty() {
                            continue;
                        }
                        found.push((
                            this_line + indent + dot_at + 1,
                            "ERROR",
                            "10505001",
                            trace_rule(
                                "L2616",
                                format!("Property '{property}' does not exist on type 'Object'."),
                            ),
                        ));
                    }
                }
                // 无注解的 `const x = <object>.<prop>`：读到的类型是 any。
                if let Some(rest) = trimmed.strip_prefix("const ") {
                    if let Some(eq) = rest.find('=') {
                        if !rest[..eq].contains(':') {
                            let value = rest[eq + 1..].trim();
                            let reads_object = object_locals
                                .iter()
                                .any(|local| value.starts_with(&format!("{local}.")));
                            if reads_object {
                                found.push((
                                    this_line + indent + "const ".len(),
                                    "ERROR",
                                    "10605008",
                                    "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                                        .to_string(),
                                ));
                            }
                        }
                    }
                }
            }
        }
        found
    }
}

/// 声明文件里的返回类型参与检查：`const n: number = helper()`（`helper(): string`）报
/// `Type 'string' is not assignable to type 'number'.`，锚在变量名（3:7）。
pub(in crate::build::stage::ets_checker) struct DeclaredReturnAssignment;

impl ArktsRule for DeclaredReturnAssignment {
    fn id(&self) -> &'static str {
        "ts-declared-return-assignment"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let declarations = ctx.declarations;
        if !declarations.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                let Some(rest) = trimmed.strip_prefix("const ") else {
                    continue;
                };
                let Some(colon) = rest.find(':') else {
                    continue;
                };
                let name = rest[..colon].trim().to_string();
                let Some(eq) = rest.find('=') else {
                    continue;
                };
                let declared_type = rest[colon + 1..eq].trim().to_string();
                let value = rest[eq + 1..].trim();
                let Some(callee) = value.split('(').next() else {
                    continue;
                };
                let callee = callee.trim();
                let Some((_, return_type)) = declarations
                    .iter()
                    .find(|(candidate, _)| candidate == callee)
                else {
                    continue;
                };
                if return_type == &declared_type {
                    continue;
                }
                // 只判「声明类型与返回类型字面不同」的情形，两处都按原文比较。
                if let Some(offset) = line.find(&format!("const {name}")) {
                    let base = this_line + offset + "const ".len();
                    found.push((
                        base,
                        "ERROR",
                        "10505001",
                        trace_rule(
                            "L4458",
                            format!(
                                "Type '{return_type}' is not assignable to type '{declared_type}'."
                            ),
                        ),
                    ));
                }
            }
        }
        found
    }
}

/// 泛型函数显式实例化后的返回类型与赋值目标不符：
/// `const n: number = first<string>(["a"])` → 5:7。
pub(in crate::build::stage::ets_checker) struct GenericReturnAssignment;

impl ArktsRule for GenericReturnAssignment {
    fn id(&self) -> &'static str {
        "ts-generic-return-assignment"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let generics = generic_return_params(ctx.line_index);
        if !generics.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                let Some(rest) = trimmed.strip_prefix("const ") else {
                    continue;
                };
                let Some(colon) = rest.find(':') else {
                    continue;
                };
                let name = rest[..colon].trim().to_string();
                let Some(eq) = rest.find('=') else {
                    continue;
                };
                let declared_type = rest[colon + 1..eq].trim().to_string();
                let value = &rest[eq + 1..];
                let Some((callee, after)) = value.split_once('<') else {
                    continue;
                };
                let callee = callee.trim();
                let Some((instantiated, _)) = after.split_once('>') else {
                    continue;
                };
                let instantiated = instantiated.trim();
                let Some((_, param)) = generics.iter().find(|(candidate, _)| candidate == callee)
                else {
                    continue;
                };
                if param != instantiated && instantiated != declared_type {
                    if let Some(offset) = line.find(&format!("const {name}")) {
                        found.push((
                            this_line + offset + "const ".len(),
                            "ERROR",
                            "10505001",
                            trace_rule(
                                "L4409",
                                format!(
                                "Type '{instantiated}' is not assignable to type '{declared_type}'."
                            ),
                            ),
                        ));
                    }
                }
            }
        }
        found
    }
}

fn constructor_bodies(source: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("constructor") {
        let start = from + at;
        from = start + "constructor".len();
        let Some(open) = source[from..].find('{') else {
            break;
        };
        let body_start = from + open + 1;
        let mut depth = 1usize;
        let mut end = source.len();
        for (offset, ch) in source[body_start..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = body_start + offset;
                        break;
                    }
                }
                _ => {}
            }
        }
        out.push((body_start, end));
        from = end;
    }
    out
}

/// 泛型函数里「返回类型就是一个类型参数」的签名：名字 → 类型参数名。
///
/// 只收这一形态：`function first<T>(items: T[]): T`。参考侧把显式实例化后的返回类型拿去和对
/// 赋值目标比较（`fixtures/ts-generic-call-type`：`const n: number = first<string>(["a"])`
/// 报 `Type 'string' is not assignable to type 'number'.`，锚在变量名 5:7）。
fn generic_return_params(line_index: &LineIndex<'_>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (_, line) in line_index.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("function ") else {
            continue;
        };
        let Some(open) = rest.find('<') else {
            continue;
        };
        let name = rest[..open].trim().to_string();
        let Some(close) = rest.find('>') else {
            continue;
        };
        if close < open {
            continue;
        }
        let params: Vec<String> = rest[open + 1..close]
            .split(',')
            .map(|part| {
                part.split("extends")
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            })
            .filter(|part| !part.is_empty())
            .collect();
        let Some(ret) = rest[close + 1..].rfind("):") else {
            continue;
        };
        let ty = rest[close + 1..][ret + 2..]
            .trim()
            .trim_end_matches('{')
            .trim()
            .to_string();
        if params.iter().any(|param| param == &ty) && !name.is_empty() {
            out.push((name, ty));
        }
    }
    out
}
