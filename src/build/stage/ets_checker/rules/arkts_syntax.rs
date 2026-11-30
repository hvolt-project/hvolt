// `arkts-no-*` syntax rules: constructs the ArkTS subset does not allow at all. Text
// scans over `ctx.source`; the anchor arithmetic is what the fixtures pin.

use super::super::{function_return_types, ArktsRule, CheckCtx};
use crate::build::compile::ets_source_map::LineIndex;

/// `import x = require("…")`（import assignment）：参考侧在同一点报两条
/// （`arkts-no-require` 10605121 与「不能用在 ES 模块里」10505001），锚在 `import`
/// （`fixtures/arkts-import-equals` 的 1:1）。
pub(in crate::build::stage::ets_checker) struct NoRequire;

impl ArktsRule for NoRequire {
    fn id(&self) -> &'static str {
        "arkts-no-require"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("import ") || !trimmed.contains(" = require(") {
                continue;
            }
            let at = this_line + (line.len() - trimmed.len());
            found.push((
                at,
                "ERROR",
                "10605121",
                "\"require\" and \"import\" assignment are not supported (arkts-no-require)"
                    .to_string(),
            ));
            found.push((
                at,
                "ERROR",
                "10505001",
                "Import assignment cannot be used when targeting ECMAScript modules. Consider using 'import * as ns from \"mod\"', 'import {a} from \"mod\"', 'import d from \"mod\"', or another module format instead."
                    .to_string(),
            ));
        }
        found
    }
}

/// 解构赋值 `[a[0], a[1]] = [a[1], a[0]]`：参考侧报
/// `Destructuring assignment is not supported (arkts-no-destruct-assignment)`，锚在赋值左侧
/// 的 `[`（`fixtures/arkts-destruct-assignment` 的 7:3）。
pub(in crate::build::stage::ets_checker) struct NoDestructAssignment;

impl ArktsRule for NoDestructAssignment {
    fn id(&self) -> &'static str {
        "arkts-no-destruct-assignment"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with('[') {
                continue;
            }
            // 赋值目标：`[...] = ...`（声明形 `const [...] = …` 不在本判据里）。
            // 左侧目标是 `] =` 之前的整段（右侧数组也含 `]`，所以不能用 rfind）。
            let Some(close) = trimmed.find("] =").or_else(|| trimmed.find("]=")) else {
                continue;
            };
            let _ = close;
            found.push((
                this_line + (line.len() - trimmed.len()),
                "ERROR",
                "10605069",
                "Destructuring assignment is not supported (arkts-no-destruct-assignment)"
                    .to_string(),
            ));
        }
        found
    }
}

/// 类里第二个及以后的 `static { }`：参考侧报
/// `Only one static block is supported (arkts-no-multiple-static-blocks)`，锚在 `static`
/// （`fixtures/arkts-multiple-static-blocks` 的 6:3）。
pub(in crate::build::stage::ets_checker) struct NoMultipleStaticBlocks;

impl ArktsRule for NoMultipleStaticBlocks {
    fn id(&self) -> &'static str {
        "arkts-no-multiple-static-blocks"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut seen = false;
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if trimmed != "static {" {
                continue;
            }
            if !seen {
                seen = true;
                continue;
            }
            found.push((
                this_line + (line.len() - trimmed.len()),
                "ERROR",
                "10605016",
                "Only one static block is supported (arkts-no-multiple-static-blocks)".to_string(),
            ));
        }
        found
    }
}

/// `const x = <调用>` 且调用的返回值是 `any`（`JSON.parse`）：参考侧报
/// `Use explicit types instead of "any", "unknown" (arkts-no-any-unknown)`，锚在绑定名
/// （`fixtures/arkts-any-from-json-parse` 的 2:7）。
pub(in crate::build::stage::ets_checker) struct NoAnyUnknown;

impl ArktsRule for NoAnyUnknown {
    fn id(&self) -> &'static str {
        "arkts-no-any-unknown"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let any_returning = ["JSON.parse("];
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix("const ") else {
                continue;
            };
            let Some(eq) = rest.find('=') else {
                continue;
            };
            if rest[..eq].contains(':') {
                continue;
            }
            let name = rest[..eq].trim().to_string();
            let value = rest[eq + 1..].trim();
            if !any_returning.iter().any(|prefix| value.starts_with(prefix)) {
                continue;
            }
            found.push((
                this_line + (line.len() - trimmed.len()) + "const ".len(),
                "ERROR",
                "10605008",
                "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                    .to_string(),
            ));
            let _ = name;
        }
        found
    }
}

/// `import … assert { type: "json" }`：参考侧在同一点报两条
/// （`arkts-no-import-assertions` 10605143 与「只在 esnext/nodenext 下支持」10505001），
/// 锚在 `assert`（`fixtures/arkts-import-assertions` 的 1:37）。
pub(in crate::build::stage::ets_checker) struct NoImportAssertions;

impl ArktsRule for NoImportAssertions {
    fn id(&self) -> &'static str {
        "arkts-no-import-assertions"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            if !line.trim_start().starts_with("import ") {
                continue;
            }
            let Some(at) = line.find(" assert ") else {
                continue;
            };
            let position = this_line + at + 1;
            found.push((
                position,
                "ERROR",
                "10605143",
                "Import assertions are not supported (arkts-no-import-assertions)".to_string(),
            ));
            found.push((
                position,
                "ERROR",
                "10505001",
                "Import assertions are only supported when the '--module' option is set to 'esnext' or 'nodenext'."
                    .to_string(),
            ));
        }
        found
    }
}

/// 类型谓词 `value is string`：参考侧报
/// `Type guarding is supported with "instanceof" and "as" (arkts-no-is)`，锚在谓词左值
/// （`fixtures/arkts-no-is` 的 1:44）。
pub(in crate::build::stage::ets_checker) struct NoIs;

impl ArktsRule for NoIs {
    fn id(&self) -> &'static str {
        "arkts-no-is"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            if !line.contains("):") {
                continue;
            }
            let Some(at) = line.find(" is ") else {
                continue;
            };
            let before = line[..at].trim_end();
            let name_start = before
                .rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .map(|index| index + 1)
                .unwrap_or(0);
            let subject = &line[name_start..before.len()];
            if subject.is_empty() {
                continue;
            }
            found.push((
                this_line + name_start,
                "ERROR",
                "10605096",
                "Type guarding is supported with \"instanceof\" and \"as\" (arkts-no-is)"
                    .to_string(),
            ));
        }
        found
    }
}

/// `function*` / `yield`：参考侧报 `Generator functions are not supported`，函数声明锚在
/// `function`（`fixtures/arkts-generators-and-require` 的 1:1），`yield` 锚在它自己（2:3）。
pub(in crate::build::stage::ets_checker) struct NoGenerators;

impl ArktsRule for NoGenerators {
    fn id(&self) -> &'static str {
        "arkts-no-generators"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            if let Some(position) = line.find("function*") {
                found.push((
                    this_line + position,
                    "ERROR",
                    "10605094",
                    "Generator functions are not supported (arkts-no-generators)".to_string(),
                ));
            } else if let Some(position) = line.find("function *") {
                found.push((
                    this_line + position,
                    "ERROR",
                    "10605094",
                    "Generator functions are not supported (arkts-no-generators)".to_string(),
                ));
            }
            if trimmed.starts_with("yield ") || trimmed == "yield" {
                found.push((
                    this_line + indent,
                    "ERROR",
                    "10605094",
                    "Generator functions are not supported (arkts-no-generators)".to_string(),
                ));
            }
        }
        found
    }
}

/// `"use shared"` 模块里 `export * from "…"` 与不带类型的 `export function`：
/// 参考侧报 `"export * from ..." is not allowed in shared module
/// (arkts-shared-module-no-wildcard-export)`（10605164），锚在 `export`
/// （`fixtures/arkts-shared-module-wildcard-export` 的 4:1）。
pub(in crate::build::stage::ets_checker) struct SharedModuleWildcardExport;

impl ArktsRule for SharedModuleWildcardExport {
    fn id(&self) -> &'static str {
        "arkts-shared-module-no-wildcard-export"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        if ctx.source.contains("\"use shared\"") || ctx.source.contains("'use shared'") {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                // 共享模块里导出的普通函数不是 Sendable 实体
                // （`fixtures/arkts-shared-module-exports` 的 5:17）。
                if let Some(rest) = trimmed.strip_prefix("export function ") {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                        .collect();
                    if !name.is_empty() {
                        found.push((this_line + (line.len() - trimmed.len()) + "export function ".len(), "ERROR", "10605163", "Only \"Sendable\" entities can be exported in shared module (arkts-shared-module-exports)"
                                .to_string()));
                    }
                }
                if !trimmed.starts_with("export * from") {
                    continue;
                }
                found.push((this_line + (line.len() - trimmed.len()), "ERROR", "10605164", "\"export * from ...\" is not allowed in shared module (arkts-shared-module-no-wildcard-export)"
                        .to_string()));
            }
        }
        found
    }
}

/// 两条类型/结构规则（`fixtures/arkts-types-and-nested-funcs`）：
/// · `arkts-no-intersection-types`（10605019）— `type X = A & B`，锚在第一个成员（1:19）；
/// · `arkts-no-conditional-types`（10605022）— `T extends U ? X : Y`，锚在 `T`（2:23）。
pub(in crate::build::stage::ets_checker) struct NoIntersectionTypes;

impl ArktsRule for NoIntersectionTypes {
    fn id(&self) -> &'static str {
        "arkts-no-intersection-types"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            let Some(rest) = trimmed.strip_prefix("type ") else {
                continue;
            };
            let Some(eq) = rest.find('=') else {
                continue;
            };
            let value = rest[eq + 1..].trim_start();
            let value_at =
                this_line + indent + "type ".len() + eq + 1 + (rest[eq + 1..].len() - value.len());
            if let Some(amp) = value.find(" & ") {
                found.push((
                    value_at,
                    "ERROR",
                    "10605019",
                    "Use inheritance instead of intersection types (arkts-no-intersection-types)"
                        .to_string(),
                ));
                let _ = amp;
            }
            if value.contains(" extends ") && value.contains('?') {
                found.push((
                    value_at,
                    "ERROR",
                    "10605022",
                    "Conditional types are not supported (arkts-no-conditional-types)".to_string(),
                ));
            }
        }
        found
    }
}

/// `with (obj) { … }`：参考侧在同一位置报三条——严格模式拒绝、块内符号退化为 `any`、
/// 以及 `arkts-no-with`（`fixtures/arkts-with-statement` 的 2:3）。
pub(in crate::build::stage::ets_checker) struct NoWith;

impl ArktsRule for NoWith {
    fn id(&self) -> &'static str {
        "arkts-no-with"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            let Some(rest) = trimmed.strip_prefix("with") else {
                continue;
            };
            if !rest.trim_start().starts_with('(') {
                continue;
            }
            let at = this_line + indent;
            found.push((
                at,
                "ERROR",
                "10505001",
                "'with' statements are not allowed in strict mode.".to_string(),
            ));
            found.push((at, "ERROR", "10505001", "The 'with' statement is not supported. All symbols in a 'with' block will have type 'any'."
                    .to_string()));
            found.push((
                at,
                "ERROR",
                "10605084",
                "\"with\" statement is not supported (arkts-no-with)".to_string(),
            ));
        }
        found
    }
}

/// 数组字面量里放对象字面量：参考侧报
/// `Array literals must contain elements of only inferrable types
/// (arkts-no-noninferrable-arr-literals)`（10605043）锚在 `[`（2:15），并对每个对象字面量
/// 再报 10605038（`fixtures/arkts-noninferrable-arr` 的 2:16、2:30）。
pub(in crate::build::stage::ets_checker) struct NonInferrableArrayLiterals;

impl ArktsRule for NonInferrableArrayLiterals {
    fn id(&self) -> &'static str {
        "arkts-no-noninferrable-arr-literals"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let Some(eq) = line.find("= [") else {
                continue;
            };
            if !trimmed.starts_with("const ") && !trimmed.starts_with("let ") {
                continue;
            }
            // 声明上写了类型（`const list: Pair[] = [ … ]`）时元素类型可推断，参考侧不报；
            // 锚点也要取 `= [ ` 的那个 `[`，不能取类型标注里的方括号
            // （`fixtures/shorthand-property` 的 72:21 与 72:27）。
            if line[..eq].contains(':') {
                continue;
            }
            let bracket = eq + 2;
            let mut cursor = eq + 2;
            if !line[cursor..].contains('{') {
                continue;
            }
            found.push((
                this_line + bracket,
                "ERROR",
                "10605043",
                "Array literals must contain elements of only inferrable types (arkts-no-noninferrable-arr-literals)"
                    .to_string()));
            while let Some(brace) = line[cursor..].find('{') {
                let at = cursor + brace;
                found.push((
                    this_line + at,
                    "ERROR",
                    "10605038",
                    "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)"
                        .to_string()));
                cursor = at + 1;
            }
        }
        found
    }
}

/// `const sequence = (1, 2);`：逗号运算符只在 `for` 里合法，参考侧在同一点报两条
/// （`arkts-no-comma-outside-loops` 10605071 与「左侧无副作用」10505001，10:19）。
pub(in crate::build::stage::ets_checker) struct CommaOperatorOutsideLoops;

impl ArktsRule for CommaOperatorOutsideLoops {
    fn id(&self) -> &'static str {
        "arkts-no-comma-outside-loops"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let Some(eq) = line.find("= (") else {
                continue;
            };
            let value = &line[eq + 3..];
            let Some(comma) = value.find(',') else {
                continue;
            };
            if value[..comma].trim().is_empty() {
                continue;
            }
            // 逗号落在对象字面量里不是逗号运算符：`const make = (): Pair => ({ a: 1, b: 2 })`
            // 的第一个逗号属于 `{ … }`（`fixtures/shorthand-property` 的 70:19，
            // 参考侧无诊断）。
            if value[..comma].contains('{') {
                continue;
            }
            // 三元表达式里的逗号属于实参或分支，不是逗号运算符：
            // `const n = (a == -1 || a == 0) ? this.x : this.x.slice(0, a)` 的第一个逗号
            // 在 `slice(…)` 的实参里（`fixtures/configuration-page` 的 1276:23）。
            if value.contains('?') {
                continue;
            }
            // 同理，`(` 未闭合时里面的逗号是实参分隔符。
            let mut depth = 0i32;
            for byte in value[..comma].bytes() {
                match byte {
                    b'(' | b'[' => depth += 1,
                    b')' | b']' => depth -= 1,
                    _ => {}
                }
            }
            if depth > 0 {
                continue;
            }
            if line.trim_start().starts_with("for ") {
                continue;
            }
            let at = this_line + eq + 3;
            found.push((
                at,
                "ERROR",
                "10605071",
                "The comma operator \",\" is supported only in \"for\" loops (arkts-no-comma-outside-loops)"
                    .to_string()));
            found.push((
                at,
                "ERROR",
                "10505001",
                "Left side of comma operator is unused and has no side effects.".to_string(),
            ));
        }
        found
    }
}

/// `Function.prototype` 被读取，以及 `bind`/`apply`/`call` 的返回值
/// （`fixtures/arkts-prototype-assignment`）：
/// · `const p = Function.prototype;` →
///   `Prototype assignment is not supported (arkts-no-prototype-assignment)`
///   （10605136），锚在 `Function`（6:24）；
/// · 这类无注解的绑定，以及 `x.bind(…)` / `x.apply(…)` / `x.call(…)` 的返回值 →
///   `arkts-no-any-unknown`（10605008），锚在绑定名（7:7、8:7、9:7）。
pub(in crate::build::stage::ets_checker) struct FunctionPrototypeAssignment;

impl ArktsRule for FunctionPrototypeAssignment {
    fn id(&self) -> &'static str {
        "arkts-no-prototype-assignment"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            let Some(rest) = trimmed.strip_prefix("const ") else {
                continue;
            };
            let Some(eq) = rest.find('=') else {
                continue;
            };
            if rest[..eq].contains(':') {
                continue;
            }
            let value = rest[eq + 1..].trim();
            if let Some(at) = line.find("Function.prototype") {
                // 锚在 `prototype`（`fixtures/arkts-prototype-assignment` 的 6:24）。
                found.push((
                    this_line + at + "Function.".len(),
                    "ERROR",
                    "10605136",
                    "Prototype assignment is not supported (arkts-no-prototype-assignment)"
                        .to_string(),
                ));
            }
            // `Function.prototype` 本身的绑定只报上面那条，不再补 any
            // （同 fixture：参考只在 7/8/9 行报）。
            if value.starts_with("Function.prototype") {
                continue;
            }
            let any_returning =
                value.contains(".bind(") || value.contains(".apply(") || value.contains(".call(");
            if any_returning {
                found.push((
                    this_line + indent + "const ".len(),
                    "ERROR",
                    "10605008",
                    "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                        .to_string(),
                ));
            }
        }
        found
    }
}

/// `+text` / `-text` 用在非 number 上：参考侧报
/// `Unary operators "+", "-" and "~" work only on numbers (arkts-no-polymorphic-unops)`，
/// 锚在运算符（`fixtures/arkts-polymorphic-unops` 的 2:18、3:17）。
pub(in crate::build::stage::ets_checker) struct PolymorphicUnaryOperators;

impl ArktsRule for PolymorphicUnaryOperators {
    fn id(&self) -> &'static str {
        "arkts-no-polymorphic-unops"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut string_locals: std::collections::HashSet<String> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("const ") {
                if let Some(eq) = rest.find('=') {
                    let name = rest[..eq].trim().to_string();
                    let value = rest[eq + 1..].trim();
                    if value.starts_with('"') || value.starts_with('\'') {
                        string_locals.insert(name);
                    }
                }
            }
        }
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let Some(eq) = trimmed.find("= ") else {
                continue;
            };
            let value = &trimmed[eq + 2..];
            let Some(operator) = value.chars().next() else {
                continue;
            };
            if !matches!(operator, '+' | '-' | '~') {
                continue;
            }
            let rest = value[1..].trim_start();
            let operand: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if !string_locals.contains(&operand) {
                continue;
            }
            let operator_at = this_line + (line.len() - trimmed.len()) + eq + 2;
            found.push((
                operator_at,
                "ERROR",
                "10605055",
                "Unary operators \"+\", \"-\" and \"~\" work only on numbers (arkts-no-polymorphic-unops)"
                    .to_string(),
            ));
        }
        found
    }
}

/// 类型位置上的 `this`（`ref: this`、`clone(): this`、`const x: this`）：参考侧报
/// `Type notation using "this" is not supported (arkts-no-typing-with-this)`（10605021），
/// 锚在 `this`；顶层出现时再补一条「只在非静态成员里可用」
/// （`fixtures/arkts-typing-with-this` 的 2:8、4:12、11:17）。
pub(in crate::build::stage::ets_checker) struct TypingWithThis;

impl ArktsRule for TypingWithThis {
    fn id(&self) -> &'static str {
        "arkts-no-typing-with-this"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            let mut from = 0usize;
            while let Some(at) = line[from..].find("this") {
                let start = from + at;
                from = start + "this".len();
                // 只认类型位置：`this` 前面是 `:` 或 `|` 或 `(`，且不是表达式里的 `this.`。
                let before = line[..start].trim_end();
                let is_type = before.ends_with(':') || before.ends_with('|');
                if !is_type {
                    continue;
                }
                // `this.plain` 是表达式里的成员访问，不是类型位置
                // （`fixtures/ui-link-plain` 的 `{ value: this.plain }`）。
                if line[start + "this".len()..].trim_start().starts_with('.') {
                    continue;
                }
                found.push((
                    this_line + start,
                    "ERROR",
                    "10605021",
                    "Type notation using \"this\" is not supported (arkts-no-typing-with-this)"
                        .to_string(),
                ));
                if trimmed.starts_with("const ") || trimmed.starts_with("let ") {
                    found.push((
                        this_line + start,
                        "ERROR",
                        "10505001",
                        "A 'this' type is available only in a non-static member of a class or interface."
                            .to_string(),
                    ));
                }
            }
        }
        found
    }
}

/// UMD 与命名空间语句（`fixtures/arkts-umd`、`fixtures/arkts-ns-statements`）：
/// · `export as namespace X;` → `arkts-no-umd`（10605130）与「只在声明文件里允许」
///   （10505001），同锚在 `export`（2:1）；
/// · namespace 里的非声明语句 → `arkts-no-ns-statements`（10605116），锚在语句
///   （4:3）。
pub(in crate::build::stage::ets_checker) struct UmdNamespaceStatements;

impl ArktsRule for UmdNamespaceStatements {
    fn id(&self) -> &'static str {
        "arkts-no-umd-ns-statements"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut namespace_depth = 0i32;
        let mut depth = 0i32;
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            if trimmed.starts_with("export as namespace ") {
                found.push((
                    this_line + indent,
                    "ERROR",
                    "10605130",
                    "Universal module definitions (UMD) are not supported (arkts-no-umd)"
                        .to_string(),
                ));
                found.push((
                    this_line + indent,
                    "ERROR",
                    "10505001",
                    "Global module exports may only appear in declaration files.".to_string(),
                ));
            }
            if trimmed.starts_with("namespace ") || trimmed.starts_with("export namespace ") {
                // 进入命名空间后的深度（本条行首的 `{` 会把 depth 加一）。
                namespace_depth = depth + 1;
            }
            // 只判命名空间的直接层级：函数体里的 `return` 不算
            // （`fixtures/arkts-export-assignment` 的 3:5）。
            if namespace_depth > 0 && depth == namespace_depth {
                // 声明关键字之外的语句：`const`/`let`/`var`/`function`/`class`/`interface`
                // 之外，都算非声明语句。
                let declaration = [
                    "const ",
                    "let ",
                    "var ",
                    "function ",
                    "class ",
                    "interface ",
                    "type ",
                    "enum ",
                    "namespace ",
                    "export ",
                    "@",
                    "//",
                    "/*",
                    "*",
                    "}",
                ]
                .iter()
                .any(|prefix| trimmed.starts_with(prefix));
                // `export = X;` 交给 `arkts-no-export-assignment`，不算命名空间语句。
                let declaration = declaration || trimmed.starts_with("export =");
                if !declaration && !trimmed.is_empty() {
                    found.push((
                        this_line + indent,
                        "ERROR",
                        "10605116",
                        "Non-declaration statements in namespaces are not supported (single semicolons are considered as empty non-delcaration statements) (arkts-no-ns-statements)"
                            .to_string(),
                    ));
                }
            }
            depth += line.matches('{').count() as i32;
            depth -= line.matches('}').count() as i32;
            if depth <= namespace_depth && namespace_depth > 0 && line.contains('}') {
                namespace_depth = 0;
            }
            if depth < 0 {
                depth = 0;
            }
        }
        found
    }
}

/// 结构化类型：把本文件的类实例传给「参数类型是本文件 interface」的函数时，参考侧报
/// `Structural typing is not supported (arkts-no-structural-typing)`，锚在实参
/// （`fixtures/arkts-structural-and-instanceof` 的 14:28）。
pub(in crate::build::stage::ets_checker) struct StructuralTyping;

impl ArktsRule for StructuralTyping {
    fn id(&self) -> &'static str {
        "arkts-no-structural-typing"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut interfaces: std::collections::HashSet<String> = Default::default();
        let mut class_locals: std::collections::HashSet<String> = Default::default();
        let mut interface_params: std::collections::HashSet<String> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("interface ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                interfaces.insert(name);
            }
            if let Some(rest) = trimmed.strip_prefix("const ") {
                if let Some(eq) = rest.find('=') {
                    let value = rest[eq + 1..].trim();
                    if let Some(rest_value) = value.strip_prefix("new ") {
                        let class: String = rest_value
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                            .collect();
                        if !class.is_empty() {
                            let name = rest[..eq].trim().to_string();
                            class_locals.insert(name);
                        }
                    }
                }
            }
            if let Some(rest) = trimmed.strip_prefix("function ") {
                if let Some(open) = rest.find('(') {
                    let name: String = rest[..open].trim().to_string();
                    if let Some(close) = rest[open..].find(')') {
                        let params = &rest[open + 1..open + close];
                        if let Some(colon) = params.find(':') {
                            let ty = params[colon + 1..].trim();
                            if interfaces.contains(ty) {
                                interface_params.insert(name);
                            }
                        }
                    }
                }
            }
        }
        if !interface_params.is_empty() && !class_locals.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                for function in &interface_params {
                    let needle = format!("{function}(");
                    let Some(at) = line.find(&needle) else {
                        continue;
                    };
                    let argument_start = at + needle.len();
                    let argument: String = line[argument_start..]
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                        .collect();
                    if !class_locals.contains(&argument) {
                        continue;
                    }
                    found.push((
                        this_line + argument_start,
                        "ERROR",
                        "10605030",
                        "Structural typing is not supported (arkts-no-structural-typing)"
                            .to_string(),
                    ));
                }
            }
        }
        found
    }
}

/// `instanceof` 三条（`fixtures/arkts-structural-and-instanceof`）：
/// · 右侧是引用类型包装（`Number`/`String`/`Boolean`）→ `"instanceof" operator is
///   partially supported (arkts-instanceof-ref-types)`（10605065），锚在右侧名（17:30）；
/// · 左侧是原始类型变量 → `The left-hand side of an 'instanceof' expression must be of
///   type 'any', an object type or a type parameter.`（10505001），锚在左侧名（17:20）。
pub(in crate::build::stage::ets_checker) struct InstanceofRefTypes;

impl ArktsRule for InstanceofRefTypes {
    fn id(&self) -> &'static str {
        "arkts-instanceof-ref-types"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut primitive_locals: std::collections::HashSet<String> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix("const ") else {
                continue;
            };
            let Some(eq) = rest.find('=') else {
                continue;
            };
            // 可能没有类型注解（`const primitive = 1;`），此时 declared 为空。
            let (name, declared) = match rest.find(':') {
                Some(colon) if colon < eq => {
                    (rest[..colon].trim().to_string(), rest[colon + 1..eq].trim())
                }
                _ => (rest[..eq].trim().to_string(), ""),
            };
            if matches!(declared, "number" | "string" | "boolean") {
                primitive_locals.insert(name.clone());
            }
            // 无注解但初值是字面量时同样推导为原始类型（`const primitive = 1;`）。
            let value = rest[eq + 1..].trim();
            let literal = value
                .trim_end_matches(';')
                .trim()
                .chars()
                .next()
                .unwrap_or(' ');
            if (declared.is_empty() || declared == "number")
                && (literal.is_ascii_digit() || literal == '"' || literal == '\'')
            {
                primitive_locals.insert(name);
            }
        }
        for (this_line, line) in ctx.line_index.lines() {
            let Some(at) = line.find(" instanceof ") else {
                continue;
            };
            let left: String = line[..at]
                .trim_end()
                .chars()
                .rev()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let right_start = at + " instanceof ".len();
            let right: String = line[right_start..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if matches!(
                right.as_str(),
                "Number" | "String" | "Boolean" | "Symbol" | "BigInt"
            ) {
                // 参考侧锚在 `instanceof` 关键字上（17:30），不是右侧类型名。
                found.push((
                    this_line + at + 1,
                    "ERROR",
                    "10605065",
                    "\"instanceof\" operator is partially supported (arkts-instanceof-ref-types)"
                        .to_string(),
                ));
            }
            if primitive_locals.contains(&left) {
                let left_start = this_line + at - left.len();
                found.push((
                    left_start,
                    "ERROR",
                    "10505001",
                    "The left-hand side of an 'instanceof' expression must be of type 'any', an object type or a type parameter."
                        .to_string(),
                ));
            }
        }
        found
    }
}

/// `Symbol()`：参考侧在调用点与后续使用点各报一条 `arkts-no-symbol`，并对访问的属性
/// 报「可能为 undefined」（`fixtures/arkts-symbol` 的 3:15、4:10、4:10）。
pub(in crate::build::stage::ets_checker) struct NoSymbol;

impl ArktsRule for NoSymbol {
    fn id(&self) -> &'static str {
        "arkts-no-symbol"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut symbol_vars: std::collections::HashSet<String> = Default::default();
        let mut symbol_sites: Vec<usize> = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if !trimmed.contains("Symbol(") {
                continue;
            }
            let indent = line.len() - trimmed.len();
            if let Some(at) = trimmed.find("Symbol(") {
                symbol_sites.push(this_line + indent + at);
            }
            let Some(rest) = trimmed.strip_prefix("const ") else {
                continue;
            };
            let Some(eq) = rest.find('=') else {
                continue;
            };
            if !rest[eq + 1..].contains("Symbol(") {
                continue;
            }
            let name: String = rest[..eq]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if !name.is_empty() {
                symbol_vars.insert(name);
            }
        }
        for at in symbol_sites {
            found.push((
                at,
                "ERROR",
                "10605002",
                "\"Symbol()\" API is not supported (arkts-no-symbol)".to_string(),
            ));
        }
        if !symbol_vars.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("const ") {
                    continue;
                }
                for variable in &symbol_vars {
                    let Some(at) = trimmed.find(&format!("{variable}.")) else {
                        continue;
                    };
                    let member: String = trimmed[at + variable.len() + 1..]
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    let indent = line.len() - trimmed.len();
                    found.push((
                        this_line + indent + at,
                        "ERROR",
                        "10605002",
                        "\"Symbol()\" API is not supported (arkts-no-symbol)".to_string(),
                    ));
                    if !member.is_empty() {
                        found.push((
                            this_line + indent + at,
                            "ERROR",
                            "10605999",
                            format!("'{variable}.{member}' is possibly 'undefined'."),
                        ));
                    }
                }
            }
        }
        found
    }
}

/// 两条语句位置规则：
/// · `const x = SomeNamespace;`（命名空间当值使用）→ `Namespaces cannot be used as
///   objects (arkts-no-ns-as-obj)`，锚在名字（`fixtures/arkts-ns-as-obj` 的 10:18）；
/// · 非首部的 `import` → `"import" statements after other statements are not allowed
///   (arkts-no-misplaced-imports)`，锚在 `import`（`fixtures/arkts-misplaced-imports`
///   的 12:1）。
pub(in crate::build::stage::ets_checker) struct NamespaceAndImportPlacement;

impl ArktsRule for NamespaceAndImportPlacement {
    fn id(&self) -> &'static str {
        "arkts-no-ns-as-obj-and-misplaced-imports"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut namespaces: std::collections::HashSet<String> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("namespace ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    namespaces.insert(name);
                }
            }
            if let Some(rest) = trimmed.strip_prefix("export namespace ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    namespaces.insert(name);
                }
            }
        }
        let mut seen_statement = false;
        let mut depth = 0i32;
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with("/*") {
                continue;
            }
            // import 出现在已有顶层语句之后。
            if trimmed.starts_with("import ") {
                if seen_statement {
                    found.push((this_line + (line.len() - trimmed.len()), "ERROR", "10605150", "\"import\" statements after other statements are not allowed (arkts-no-misplaced-imports)"
                            .to_string()));
                }
                continue;
            }
            // 顶层语句从第 0 列起：多行 import 的续行有缩进
            // （`fixtures/create-new-config` 的 3-8 行是同一个 import 的成员列表，
            // 参考侧不把 11 行的下一条 import 判成 misplaced）。
            let indent = line.len() - trimmed.len();
            if depth == 0 && indent == 0 && !trimmed.starts_with('}') && !trimmed.starts_with('@') {
                seen_statement = true;
            }
            depth += line.matches('{').count() as i32;
            depth -= line.matches('}').count() as i32;
            if depth < 0 {
                depth = 0;
            }
            // 命名空间名出现在 `= ` 右侧且不像成员访问。
            if let Some(eq) = trimmed.find("= ") {
                // `export = X` 由 `arkts-no-export-assignment` 负责
                // （`fixtures/arkts-export-assignment`）。
                if trimmed.starts_with("export =") {
                    continue;
                }
                let value = trimmed[eq + 2..].trim();
                let candidate: String = value
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                if namespaces.contains(&candidate) {
                    let rest = value[candidate.len()..].trim_start();
                    if rest.is_empty() || rest.starts_with(';') {
                        if let Some(position) = line.find(&format!("= {candidate}")) {
                            found.push((
                                this_line + position + "= ".len(),
                                "ERROR",
                                "10605114",
                                "Namespaces cannot be used as objects (arkts-no-ns-as-obj)"
                                    .to_string(),
                            ));
                        }
                    }
                }
            }
        }
        found
    }
}

/// `new.target` is not supported (10605132). The reference anchors it on `new`
/// (`fixtures/arkts-new-target` 4:10).
pub(in crate::build::stage::ets_checker) struct NoNewTarget;

impl ArktsRule for NoNewTarget {
    fn id(&self) -> &'static str {
        "arkts-no-new-target"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let mut from = 0usize;
            while let Some(at) = line[from..].find("new.target") {
                let start = from + at;
                from = start + "new.target".len();
                found.push((
                    this_line + start,
                    "ERROR",
                    "10605132",
                    "\"new.target\" is not supported (arkts-no-new-target)".to_string(),
                ));
            }
        }
        found
    }
}

/// `class X extends <函数名>`：参考侧报
/// `Type '() => number' is not a constructor function type.`，锚在基名
/// （`fixtures/arkts-extends-function` 的 10:23）。参考侧不印规则名，`id` 用 fixture 的名字。
pub(in crate::build::stage::ets_checker) struct ExtendsFunction;

impl ArktsRule for ExtendsFunction {
    fn id(&self) -> &'static str {
        "arkts-extends-function"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let returns = function_return_types(ctx.program);
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("class ") {
                continue;
            }
            let Some(at) = trimmed.find(" extends ") else {
                continue;
            };
            let tail = &trimmed[at + " extends ".len()..];
            let name: String = tail
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let Some(returned) = returns.get(&name) else {
                continue;
            };
            if let Some(position) = line.find(&format!("extends {name}")) {
                found.push((
                    this_line + position + "extends ".len(),
                    "ERROR",
                    "10505001",
                    format!("Type '() => {returned}' is not a constructor function type."),
                ));
            }
        }
        found
    }
}

/// `@<变量名>` 当装饰器（不是函数、不是 ArkUI 装饰器）：参考侧报一条无位置的
/// `Unable to resolve signature of class decorator when called as an expression.`
/// （`fixtures/ui-decorator-not-callable`）。
pub(in crate::build::stage::ets_checker) struct ClassDecoratorNotCallable;

impl ArktsRule for ClassDecoratorNotCallable {
    fn id(&self) -> &'static str {
        "ts-class-decorator-not-callable"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let arkui = [
            "Entry",
            "Component",
            "ComponentV2",
            "CustomDialog",
            "State",
            "Prop",
            "Link",
            "Provide",
            "Consume",
            "Observed",
            "ObservedV2",
            "Track",
            "Watch",
            "Builder",
            "BuilderParam",
            "Styles",
            "Extend",
            "Local",
            "Param",
            "Once",
            "Event",
            "Monitor",
            "Computed",
            "Require",
            "Reusable",
            "Concurrent",
            "Sendable",
            "AnimatableExtend",
            "LocalBuilder",
            "Preview",
        ];
        let declared: std::collections::HashSet<String> =
            function_return_types(ctx.program).keys().cloned().collect();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix('@') else {
                continue;
            };
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            // 本文件声明的函数（含返回 `object` 的）由其它判据负责，
            // 这里只处理「绑定到字面量的名字」
            // （`fixtures/arkts-decorator-obj-literal` 已有 `Type '{}' ...` 那条）。
            let is_function = ctx.source.contains(&format!("function {name}("));
            if name.is_empty()
                || arkui.contains(&name.as_str())
                || declared.contains(&name)
                || is_function
                || name.contains('.')
            {
                continue;
            }
            // 只对「后面跟着 class」的装饰器报，避免把状态字段装饰器算进来。
            let after_line = (this_line + line.len() + 1).min(ctx.source.len());
            let next = ctx.source[after_line..]
                .lines()
                .find(|line| !line.trim().is_empty() && !line.trim().starts_with('@'));
            let is_class = next
                .map(|line| line.trim_start().starts_with("class "))
                .unwrap_or(false);
            if !is_class {
                continue;
            }
            // 锚在装饰器名（`@` 之后），后缀按该名字绑定的字面量类型推断
            // （`fixtures/ui-decorator-not-callable` 的 4:2，`Type 'Number' ...`）。
            let bound = ctx.source[..this_line]
                .lines()
                .rev()
                .find_map(|line| {
                    let line = line.trim_start();
                    let rest = line.strip_prefix("const ")?;
                    let eq = rest.find('=')?;
                    if rest[..eq].trim() != name {
                        return None;
                    }
                    let value = rest[eq + 1..].trim().trim_end_matches(';');
                    if value.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                        Some("Number")
                    } else if value.starts_with('"') {
                        Some("String")
                    } else {
                        Some("Object")
                    }
                })
                .unwrap_or("Object");
            found.push((
                this_line + (line.len() - trimmed.len()) + 1,
                "ERROR",
                "10505001",
                format!(
                    "Unable to resolve signature of class decorator when called as an expression. This expression is not callable. Type '{bound}' has no call signatures."
                )));
        }
        found
    }
}

/// 装饰器实参里的对象字面量：参考侧同样报
/// `Object literal must correspond to some explicitly declared class or interface
/// (arkts-no-untyped-obj-literals)`，锚在 `{`
/// （`fixtures/arkts-decorator-obj-literal` 的 6:12）。
pub(in crate::build::stage::ets_checker) struct DecoratorObjectLiteral;

impl ArktsRule for DecoratorObjectLiteral {
    fn id(&self) -> &'static str {
        "ts-decorator-obj-literal"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        // SDK 声明的装饰器形参类型可查，参考侧不把它的实参判成无类型字面量
        // （`fixtures/user-intent` 的 `@InsightIntentLink({…})` 金标为空）；只有本项目
        // 自己声明的装饰器才报（`fixtures/arkts-decorator-obj-literal` 的
        // `@Configure(options: object)`，6:12）。
        let mut sdk_decorators: std::collections::HashSet<String> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            if !line.trim_start().starts_with("import ") {
                continue;
            }
            let sdk = line.contains("from '@ohos.")
                || line.contains("from \"@ohos.")
                || line.contains("from '@kit.")
                || line.contains("from \"@kit.");
            if !sdk {
                continue;
            }
            if let (Some(open), Some(close)) = (line.find('{'), line.find('}')) {
                if close > open {
                    for name in line[open + 1..close].split(',') {
                        let name = name.trim();
                        if !name.is_empty() {
                            sdk_decorators.insert(name.to_string());
                        }
                    }
                }
            }
        }
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with('@') {
                continue;
            }
            let decorator: String = trimmed[1..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            // Built-in decorators take an option object as well — `@Entry({ useSharedStorage:
            // true })`, `@Monitor({ enableWildcard: true }, …)` — and the reference does not
            // treat those literals as untyped (measured on fixtures/probe-use-shared-storage
            // and fixtures/probe-monitor-wildcard, whose goldens carry no diagnostic).
            //
            // `Reusable` / `ReusableV2` belong here for the same reason and are declared that
            // way in the SDK: `declarations/common.d.ts:1376`/`:1386` spell them
            // `ClassDecorator & ((options: ReusableOptions) => ClassDecorator)`, and
            // `ReusableOptions` (`:142`) declares `memoryOptimizationStrategy:
            // ReusableMemOptStrategy`. Without them the rule rejected
            // `@Reusable({ memoryOptimizationStrategy: ReusableMemOptStrategy.DEFAULT })` at
            // the `{` (10605038), where the reference compiles it and emits the
            // `super["__setReusableMemOptStrategy__Internal"](…)` guard (probe
            // /tmp/r02-probe-reuse-memopt).
            const BUILTIN_DECORATORS_WITH_OBJECT_ARGS: [&str; 5] =
                ["Entry", "Monitor", "Component", "Reusable", "ReusableV2"];
            if sdk_decorators.contains(&decorator)
                || BUILTIN_DECORATORS_WITH_OBJECT_ARGS.contains(&decorator.as_str())
            {
                continue;
            }
            let Some(open) = trimmed.find("({") else {
                continue;
            };
            found.push((
                this_line + (line.len() - trimmed.len()) + open + 1,
                "ERROR",
                "10605038",
                "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)"
                    .to_string()));
            // 装饰器函数返回的不是函数（这里只认 `object` / `Object`）：参考侧再报一条
            // 不可调用，锚在装饰器名（同 fixture 的 6:2）。
            let name: String = trimmed[1..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if object_returning_functions(ctx.line_index).contains(&name) {
                found.push((
                    this_line + (line.len() - trimmed.len()) + 1,
                    "ERROR",
                    "10505001",
                    "Unable to resolve signature of class decorator when called as an expression. This expression is not callable. Type '{}' has no call signatures."
                        .to_string()));
            }
        }
        found
    }
}

/// 返回类型写成 `object` / `Object` 的函数名：用它们做装饰器时参考侧报不可调用
/// （`fixtures/arkts-decorator-obj-literal` 的 6:2）。
fn object_returning_functions(line_index: &LineIndex<'_>) -> Vec<String> {
    let mut names = Vec::new();
    for (_, line) in line_index.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("function ") else {
            continue;
        };
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if name.is_empty() {
            continue;
        }
        let tail = &rest[name.len()..];
        if tail.contains("): object") || tail.contains("): Object") {
            names.push(name);
        }
    }
    names
}
