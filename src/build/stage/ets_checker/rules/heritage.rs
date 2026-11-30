// Class and interface declaration shape: what may `extend` / `implements` what, which
// members a declaration has to spell out, and which member accesses are allowed from
// outside. Text scans over `ctx.source`, plus the two tree walks over `ctx.program`.

use oxc_ast::ast::{Class, ClassElement, Program};
use oxc_ast_visit::Visit;

use super::super::{
    class_names, instance_bindings, strip_declaration_modifiers, trace_rule, ArktsRule, CheckCtx,
};
use crate::build::compile::ets_source_map::LineIndex;

/// `interface B extends A` 且 B 把 A 的同名属性改成不同类型：参考侧报
/// `Interface 'B' incorrectly extends interface 'A'.`（无位置）
/// （`fixtures/interface-extend-same-prop`）。
pub(in crate::build::stage::ets_checker) struct InterfaceExtendSameProp;

impl ArktsRule for InterfaceExtendSameProp {
    fn id(&self) -> &'static str {
        "ts-interface-extend-same-prop"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        // interface 名 → (属性名 → 类型)
        let mut bodies: std::collections::HashMap<
            String,
            std::collections::HashMap<String, String>,
        > = Default::default();
        let mut pending: Option<String> = None;
        let mut depth = 0i32;
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("interface ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    bodies.entry(name.clone()).or_default();
                    pending = Some(name);
                    depth = 0;
                }
                continue;
            }
            if let Some(name) = &pending {
                let mut from = 0usize;
                while let Some(at) = line[from..].find(':') {
                    let start = from + at;
                    from = start + 1;
                    let head = line[..start].trim_end();
                    let prop: String = head
                        .chars()
                        .rev()
                        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    if prop.is_empty() {
                        continue;
                    }
                    let tail: String = line[start + 1..]
                        .chars()
                        .take_while(|c| *c != ';' && *c != ',' && *c != '}')
                        .collect();
                    let declared = tail.trim();
                    if declared.is_empty() {
                        continue;
                    }
                    if let Some(map) = bodies.get_mut(name) {
                        map.insert(prop, declared.to_string());
                    }
                }
                depth += line.matches('{').count() as i32;
                depth -= line.matches('}').count() as i32;
                if depth <= 0 && line.contains('}') {
                    pending = None;
                }
            }
        }
        for (this_line, line) in ctx.line_index.lines() {
            let line_origin = this_line;
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix("interface ") else {
                continue;
            };
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let Some(ext_at) = rest.find(" extends ") else {
                continue;
            };
            let parent: String = rest[ext_at + " extends ".len()..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let (Some(child_map), Some(parent_map)) = (bodies.get(&name), bodies.get(&parent))
            else {
                continue;
            };
            let clash = child_map.iter().find_map(|(prop, ty)| {
                parent_map
                    .get(prop)
                    .filter(|base| *base != ty)
                    .map(|base| (prop.clone(), ty.clone(), base.clone()))
            });
            let Some((prop, child_ty, parent_ty)) = clash else {
                continue;
            };
            // 位置锚在子接口名（`fixtures/interface-extend-same-prop` 的 6:11），
            // 消息里带上不兼容的属性与两个类型。
            let indent = line.len() - trimmed.len();
            found.push((
                    line_origin + indent + "interface ".len(),
                    "ERROR",
                    "10505001",
                    trace_rule("L4807", format!(
                    "Interface '{name}' incorrectly extends interface '{parent}'. Types of property '{prop}' are incompatible. Type '{child_ty}' is not assignable to type '{parent_ty}'."
                    )),
                ));
        }
        found
    }
}

/// 两条 clause 规则（`fixtures/arkts-heritage-clauses`）：
/// · `class X extends <interface>` → `Cannot extend an interface 'Y'. Did you mean
///   'implements'?`（10505001），锚在接口名（9:29）；
/// · `class X implements <class>` → `Classes cannot be specified in "implements" clause
///   (arkts-implements-only-iface)`（10605051），锚在类名（12:34）；
/// 以及 `constructor(): void` 上的返回类型（`Type annotation cannot appear on a
/// constructor declaration.`，16:18）。
pub(in crate::build::stage::ets_checker) struct HeritageClauses;

impl ArktsRule for HeritageClauses {
    fn id(&self) -> &'static str {
        "ts-heritage-clauses"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut interfaces: std::collections::HashSet<String> = Default::default();
        let mut classes: std::collections::HashSet<String> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("interface ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                interfaces.insert(name);
            } else if let Some(rest) = trimmed.strip_prefix("class ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                classes.insert(name);
            }
        }
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("class ") {
                // `class Holder<T extends Named>` 的 `extends` 在泛型参数里，不是继承
                // （`fixtures/ts-generic-constraint-class` 的参考侧 exit=0）。
                let generic_at = rest.find('<');
                if let Some(at) = rest
                    .find(" extends ")
                    .filter(|at| generic_at.is_none_or(|open| *at < open))
                {
                    let tail = &rest[at + " extends ".len()..];
                    let name: String = tail
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    // 同名类型与命名空间冲突时（`arkts-unique-names`），参考侧只报前者，
                    // 这里不再补 `Cannot extend an interface`
                    // （`fixtures/arkts-extends-interface-name` 的 2:11 单独一条）。
                    let shadowed = ctx.line_index.lines().any(|(_, other)| {
                        other.trim_start().starts_with(&format!("namespace {name}"))
                    }) || ctx
                        .out
                        .iter()
                        .any(|diagnostic| diagnostic.code == "10605004");
                    if interfaces.contains(&name) && !shadowed {
                        if let Some(position) = line.find(&name) {
                            found.push((
                                this_line + position,
                                "ERROR",
                                "10505001",
                                format!(
                                    "Cannot extend an interface '{name}'. Did you mean 'implements'?"
                                )));
                        }
                    }
                }
            }
            if let Some(at) = trimmed.find(" implements ") {
                let tail = &trimmed[at + " implements ".len()..];
                let name: String = tail
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if classes.contains(&name) {
                    if let Some(position) = line.find(&name) {
                        found.push((
                            this_line + position,
                            "ERROR",
                            "10605051",
                            "Classes cannot be specified in \"implements\" clause (arkts-implements-only-iface)"
                                .to_string()));
                    }
                    // 同一行再报一条「不正确实现」，锚在实现者名字（12:7），消息里带上
                    // 目标类中缺失的第一个成员。
                    let implementer: String = rest_head(trimmed);
                    let missing = class_property_names(ctx.line_index, &name)
                        .into_iter()
                        .find(|property| {
                            !class_property_names(ctx.line_index, &implementer).contains(property)
                        });
                    if let Some(property) = missing {
                        let at = this_line + (line.len() - trimmed.len()) + "class ".len();
                        found.push((
                            at,
                            "ERROR",
                            "10505001",
                            format!(
                                "Class '{implementer}' incorrectly implements class '{name}'. Did you mean to extend '{name}' and inherit its members as a subclass? Property '{property}' is missing in type '{implementer}' but required in type '{name}'."
                            )));
                    }
                }
            }
            if let Some(at) = trimmed.find("constructor(") {
                if let Some(close) = trimmed[at..].find("):") {
                    let colon = at + close + 1;
                    found.push((
                        this_line + (line.len() - trimmed.len()) + colon + 2,
                        "ERROR",
                        "10505001",
                        "Type annotation cannot appear on a constructor declaration.".to_string(),
                    ));
                }
            }
        }
        found
    }
}

/// 类 `implements` 接口但缺必需成员：参考侧报
/// `Class '<C>' incorrectly implements interface '<I>'.`（无位置，
/// `fixtures/ts-implements-missing`）。
pub(in crate::build::stage::ets_checker) struct ImplementsMissingMember;

impl ArktsRule for ImplementsMissingMember {
    fn id(&self) -> &'static str {
        "ts-implements-missing"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        // interface 名 → 必需成员集合
        let mut iface_members: std::collections::HashMap<String, Vec<String>> = Default::default();
        let mut current: Option<String> = None;
        let mut depth = 0i32;
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("interface ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    iface_members.entry(name.clone()).or_default();
                    current = Some(name);
                    depth = 0;
                }
                continue;
            }
            if let Some(name) = &current {
                let mut from = 0usize;
                while let Some(at) = line[from..].find(':') {
                    let start = from + at;
                    from = start + 1;
                    let member: String = line[..start]
                        .trim_end()
                        .chars()
                        .rev()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    if member.is_empty() {
                        continue;
                    }
                    if let Some(list) = iface_members.get_mut(name) {
                        list.push(member);
                    }
                }
                depth += line.matches('{').count() as i32;
                depth -= line.matches('}').count() as i32;
                if depth <= 0 && line.contains('}') {
                    current = None;
                }
            }
        }
        // `class C implements I` → C 体里声明的成员
        let mut class_members: std::collections::HashMap<String, Vec<String>> = Default::default();
        let mut current_class: Option<String> = None;
        let mut depth = 0i32;
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let declares = trimmed.starts_with("class ") || trimmed.starts_with("export class ");
            if declares {
                let head = trimmed
                    .trim_start_matches("export ")
                    .trim_start_matches("class ");
                let name: String = head
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                class_members.entry(name.clone()).or_default();
                current_class = Some(name);
                depth = 0;
                continue;
            }
            if let Some(name) = &current_class {
                let mut from = 0usize;
                while let Some(at) = line[from..].find(':') {
                    let start = from + at;
                    from = start + 1;
                    let member: String = line[..start]
                        .trim_end()
                        .chars()
                        .rev()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    if member.is_empty() {
                        continue;
                    }
                    if let Some(list) = class_members.get_mut(name) {
                        if !list.contains(&member) {
                            list.push(member);
                        }
                    }
                }
                depth += line.matches('{').count() as i32;
                depth -= line.matches('}').count() as i32;
                if depth <= 0 && line.contains('}') {
                    current_class = None;
                }
            }
        }
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let head = trimmed
                .strip_prefix("export ")
                .unwrap_or(trimmed)
                .strip_prefix("class ");
            let Some(head) = head else { continue };
            let class_name: String = head
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let Some(impl_at) = head.find(" implements ") else {
                continue;
            };
            let iface: String = head[impl_at + " implements ".len()..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let (Some(required), Some(declared)) =
                (iface_members.get(&iface), class_members.get(&class_name))
            else {
                continue;
            };
            let Some(first_missing) = required.iter().find(|member| !declared.contains(member))
            else {
                continue;
            };
            // 锚在类名（`fixtures/ts-implements-missing` 的 7:7），消息带上第一个缺的成员。
            let indent = line.len() - trimmed.len();
            let name_at = indent + line[indent..].find(&class_name).unwrap_or(0);
            found.push((this_line + name_at, "ERROR", "10505001", format!(
                    "Class '{class_name}' incorrectly implements interface '{iface}'. Property '{first_missing}' is missing in type '{class_name}' but required in type '{iface}'."
                )));
        }
        found
    }
}

/// `interface X extends Y` 而 `Y` 是 class：参考侧报
/// `Interfaces cannot extend classes (arkts-extends-only-class)`，锚在 `Y`
/// （`fixtures/arkts-interface-extends-class` 的 6:26）。
pub(in crate::build::stage::ets_checker) struct InterfaceExtendsClass;

impl ArktsRule for InterfaceExtendsClass {
    fn id(&self) -> &'static str {
        "arkts-extends-only-class"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut class_names: std::collections::HashSet<String> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let rest = trimmed
                .strip_prefix("export ")
                .unwrap_or(trimmed)
                .strip_prefix("class ");
            if let Some(rest) = rest {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    class_names.insert(name);
                }
            }
        }
        if !class_names.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                let Some(rest) = trimmed.strip_prefix("interface ") else {
                    continue;
                };
                let Some(at) = rest.find(" extends ") else {
                    continue;
                };
                let parent: String = rest[at + " extends ".len()..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !class_names.contains(&parent) {
                    continue;
                }
                let indent = line.len() - trimmed.len();
                let parent_at = indent + "interface ".len() + at + " extends ".len();
                found.push((
                    this_line + parent_at,
                    "ERROR",
                    "10605104",
                    "Interfaces cannot extend classes (arkts-extends-only-class)".to_string(),
                ));
            }
        }
        found
    }
}

/// 在实例位置访问 `static` 成员：参考侧报
/// `Property '<m>' does not exist on type '<C>'. Did you mean to access the static member
/// '<C>.<m>' instead?`，锚在成员名（`fixtures/ts-static-member-access` 的 7:16）。
///
/// 原块读 `checker.class_names` 与 `checker.instances`，两者都是解析树的纯函数
/// （`class_names(&program)` / `instance_bindings(&program)`），这里按
/// `ctx.program` 重算，取值与搬过来之前相同。
pub(in crate::build::stage::ets_checker) struct StaticMemberViaInstance;

impl ArktsRule for StaticMemberViaInstance {
    fn id(&self) -> &'static str {
        "ts-static-member-access"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let known_classes = class_names(ctx.program);
        let instances = instance_bindings(ctx.program);
        // 类名 → static 成员集合
        let mut statics: std::collections::HashMap<String, Vec<String>> = Default::default();
        let mut current: Option<String> = None;
        let mut depth = 0i32;
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let declares = trimmed.starts_with("class ") || trimmed.starts_with("export class ");
            if declares {
                let head = trimmed
                    .trim_start_matches("export ")
                    .trim_start_matches("class ");
                let name: String = head
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                statics.entry(name.clone()).or_default();
                current = Some(name);
                depth = 0;
                continue;
            }
            if let Some(name) = &current {
                let body = trimmed
                    .strip_prefix("static ")
                    .or_else(|| trimmed.strip_prefix("public static "))
                    .or_else(|| trimmed.strip_prefix("private static "));
                if let Some(rest) = body {
                    let member: String = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if !member.is_empty() {
                        if let Some(list) = statics.get_mut(name) {
                            list.push(member);
                        }
                    }
                }
                depth += line.matches('{').count() as i32;
                depth -= line.matches('}').count() as i32;
                if depth <= 0 && line.contains('}') {
                    current = None;
                }
            }
        }
        for (class, members) in &statics {
            for member in members {
                for (this_line, line) in ctx.line_index.lines() {
                    let trimmed = line.trim_start();
                    if trimmed.starts_with("static ") {
                        continue;
                    }
                    let needle = format!(".{member}");
                    let Some(at) = trimmed.find(&needle) else {
                        continue;
                    };
                    // 后面还接着标识符字符时不是一个成员名：`.onClick(` 里的 `.on` 不是
                    // `on` 成员的读取（`fixtures/configuration-page` 的 852:14）。
                    if trimmed[at + needle.len()..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$')
                    {
                        continue;
                    }
                    // `Holder.total` 与 `this.total` 都不是实例位置。
                    let base = trimmed[..at].trim_end();
                    if base.ends_with(class) || base.ends_with("this") {
                        continue;
                    }
                    // 通过类名调用静态成员是合法写法：`EventHub.on(…)` 里的 `on` 就是
                    // `EventHub` 的静态方法（`fixtures/configuration-page` 的 852:14，
                    // 参考侧无诊断）。只有拿其它**实例**去读这个成员才报。
                    if known_classes.contains(base) {
                        continue;
                    }
                    // 名字相同不等于同一个类型：`data.targetVersion` 里的 `data` 是回调参数，
                    // 与本文件的静态成员只是同名。这个文本级规则判不了 base 的类型，所以只有
                    // base 确实是本文件 `new` 出来的实例时才报。
                    if !instances.contains_key(base) {
                        continue;
                    }
                    let indent = line.len() - trimmed.len();
                    found.push((this_line + indent + at + 1, "ERROR", "10505001", trace_rule("L6027", format!(
                            "Property '{member}' does not exist on type '{class}'. Did you mean to access the static member '{class}.{member}' instead?"
                        ))));
                }
            }
        }
        found
    }
}

/// `obj[key]` 形式的字段索引访问：参考侧报
/// `Indexed access is not supported for fields (arkts-no-props-by-index)`，锚在对象名
/// （`fixtures/arkts-props-by-index-and-private` 的 3:18）。数组/字符串的索引不在此列，
/// 故只看「被索引的标识符是一个类的实例」这一可判形态。
/// 类外访问 `private` 成员：锚在成员名（11:30）。
pub(in crate::build::stage::ets_checker) struct PrivateMemberAccess;

impl ArktsRule for PrivateMemberAccess {
    fn id(&self) -> &'static str {
        "ts-private-member-access"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let (privates, _) = private_members(ctx.program);
        if !privates.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                for (class, members) in &privates {
                    for member in members {
                        let needle = format!(".{member}");
                        let Some(position) = line.find(&needle) else {
                            continue;
                        };
                        // 类自身的定义行（`private hidden`）与类内 `this.<member>` 都不算越界访问。
                        if line.trim_start().starts_with("private ") {
                            continue;
                        }
                        if line[..position].trim_end().ends_with("this") {
                            continue;
                        }
                        // 模板字符串里的表达式不判访问修饰符：`` `${StaticMemberModifier.count}` ``
                        // 参考侧一条都不报（`fixtures/static-member-modifier` 的 golden 为空）。
                        let before = &line[..position];
                        if let Some(at) = before.rfind("${") {
                            if !before[at..].contains('}') {
                                continue;
                            }
                        }
                        // 通过类名读 `static` 成员不判访问修饰符：参考侧对
                        // `V2StaticMemberModifier.label`（`private static label`）同样不报
                        // （`fixtures/v2-static-member-modifier` 的 golden 为空，16:35）。
                        let receiver: String = before
                            .trim_end()
                            .chars()
                            .rev()
                            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect();
                        if receiver.chars().next().is_some_and(|c| c.is_uppercase()) {
                            continue;
                        }
                        found.push((
                        this_line + position + 1,
                        "ERROR",
                        "10505001",
                        format!(
                            "Property '{member}' is private and only accessible within class '{class}'."
                        )));
                    }
                }
            }
        }
        found
    }
}

/// 类外访问 `protected` 成员：消息与 private 同形，锚也在成员名
/// （`fixtures/ts-protected-access` 的 7:16）。
pub(in crate::build::stage::ets_checker) struct ProtectedMemberAccess;

impl ArktsRule for ProtectedMemberAccess {
    fn id(&self) -> &'static str {
        "ts-protected-member-access"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let (_, protecteds) = private_members(ctx.program);
        if !protecteds.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                for (class, members) in &protecteds {
                    for member in members {
                        let needle = format!(".{member}");
                        let Some(position) = line.find(&needle) else {
                            continue;
                        };
                        if line.trim_start().starts_with("protected ") {
                            continue;
                        }
                        if line[..position].trim_end().ends_with("this") {
                            continue;
                        }
                        // 模板字符串里的表达式不判访问修饰符：`` `${StaticMemberModifier.count}` ``
                        // 参考侧一条都不报（`fixtures/static-member-modifier` 的 golden 为空）。
                        let before = &line[..position];
                        if let Some(at) = before.rfind("${") {
                            if !before[at..].contains('}') {
                                continue;
                            }
                        }
                        // 通过类名读 `static` 成员不判访问修饰符：参考侧对
                        // `V2StaticMemberModifier.label`（`private static label`）同样不报
                        // （`fixtures/v2-static-member-modifier` 的 golden 为空，16:35）。
                        let receiver: String = before
                            .trim_end()
                            .chars()
                            .rev()
                            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect();
                        if receiver.chars().next().is_some_and(|c| c.is_uppercase()) {
                            continue;
                        }
                        found.push((
                        this_line + position + 1,
                        "ERROR",
                        "10505001",
                        format!(
                            "Property '{member}' is protected and only accessible within class '{class}' and its subclasses."
                        )));
                    }
                }
            }
        }
        found
    }
}

/// 只有声明没有实现的构造器：参考侧报 tsc 的 2390
/// `Constructor implementation is missing.`（消息表 `typescript.js:10190`），控制台码是
/// 10505001（不带 `(arkts-` 后缀 → 没有 FAQ 行）。
///
/// 判据（参考侧 `checkFunctionImplementations`）：
/// * 每个声明节点按 symbol 收齐后，`lastSeenNonAmbientDeclaration` 没有 body、没有
///   `abstract`、没有 `?` 时调 `reportImplementationExpectedError`
///   （`typescript.js:75459`）；
/// * 同一 symbol 的前一条声明与后一条不是紧邻同类声明时也报前一条
///   （`typescript.js:75420`）；
/// * `reportImplementationExpectedError` 里锚 `node.name`
///   （`typescript.js:75380`-`:75382`），即构造器名。
///
/// 因此：任何类都判（与 `@Sendable` 无关）；只报一条，锚在最后那条无体声明；有实现体就
/// 不报；`abstract` 声明不给这条。
/// 回归验证：`probes/probe-rule-ctor-nobody-plain`（4:3）、
/// `probes/probe-rule-ctor-two-decls`（只有 5:3）、
/// `probes/probe-rule-ctor-overload-impl-plain`（零诊断）。
pub(in crate::build::stage::ets_checker) struct ConstructorImplementationMissing;

impl ArktsRule for ConstructorImplementationMissing {
    fn id(&self) -> &'static str {
        "ts-constructor-implementation-missing"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut depth = 0i32;
        // 正在扫描的类：(类体所在的深度, 无体声明位置, 是否已有实现体)。
        let mut class_state: Option<(i32, Vec<usize>, bool)> = None;
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            if class_state.is_none() {
                if is_class_declaration(trimmed) {
                    class_state = Some((depth + 1, Vec::new(), false));
                }
            } else if let Some((body_depth, declarations, has_body)) = class_state.as_mut() {
                // 只判类体的直接成员：嵌套块里的 `constructor` 不是成员声明。
                if depth == *body_depth {
                    let member = strip_member_modifiers(trimmed);
                    if let Some(parameters) = member.strip_prefix("constructor") {
                        if parameters.starts_with('(') {
                            // 声明以 `;` 结尾且参数表在本行闭合；其它写法（`(` 跨行、
                            // 以 `{` 开头等）一律按「有实现体」处理 —— 宁可漏报不误报。
                            let balanced =
                                trimmed.matches('(').count() == trimmed.matches(')').count();
                            // `abstract` 构造器声明不给这条
                            // （`typescript.js:75459` 的
                            // `!hasSyntacticModifier(..., Abstract)`）。
                            let is_abstract = trimmed.starts_with("abstract ");
                            if trimmed.ends_with(';') && balanced && !is_abstract {
                                declarations.push(this_line + indent);
                            } else {
                                *has_body = true;
                            }
                        }
                    }
                }
            }
            depth += line.matches('{').count() as i32;
            depth -= line.matches('}').count() as i32;
            if let Some((body_depth, declarations, has_body)) = class_state.as_ref() {
                if depth < *body_depth {
                    if !*has_body {
                        if let Some(at) = declarations.last() {
                            found.push((
                                *at,
                                "ERROR",
                                "10505001",
                                "Constructor implementation is missing.".to_string(),
                            ));
                        }
                    }
                    class_state = None;
                }
            }
        }
        found
    }
}

/// `const x: SomeClass = { … }` 里出现了该类没有的属性：参考侧报
/// `Object literal must correspond to some explicitly declared class or interface
/// (arkts-no-untyped-obj-literals)`，锚在 `{`
/// （`fixtures/arkts-obj-literal-extra-prop` 的 6:24）。
pub(in crate::build::stage::ets_checker) struct UntypedObjectLiteral;

impl ArktsRule for UntypedObjectLiteral {
    fn id(&self) -> &'static str {
        "arkts-no-untyped-obj-literals"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut class_props: std::collections::HashMap<String, Vec<String>> = Default::default();
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("class ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    class_props.entry(name).or_default();
                }
            }
        }
        for (name, properties) in class_props.iter_mut() {
            *properties = class_property_names(ctx.line_index, name);
        }
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let Some(colon) = trimmed.find(": ") else {
                continue;
            };
            let after = trimmed[colon + 2..].trim_start();
            let declared: String = after
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let Some(known) = class_props.get(&declared) else {
                continue;
            };
            let Some(brace) = after.find('{') else {
                continue;
            };
            let Some(close) = after.rfind('}') else {
                continue;
            };
            let body = &after[brace + 1..close];
            let unknown = body
                .split(',')
                .map(|part| {
                    part.split(':')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .to_string()
                })
                .find(|key| {
                    !key.is_empty()
                        && key
                            .chars()
                            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
                        && !known.contains(key)
                });
            let Some(unknown) = unknown else {
                continue;
            };
            if let Some(position) = line.find("= {") {
                found.push((
                    this_line + position + "= ".len(),
                    "ERROR",
                    "10605038",
                    "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)"
                        .to_string(),
                ));
                // 同一点再报一条不可赋值，锚在多余属性名上，并列出字面量的推断类型。
                let mut shape: Vec<String> = Vec::new();
                for part in body.split(',') {
                    let mut pieces = part.splitn(2, ':');
                    let key = pieces.next().unwrap_or_default().trim();
                    let value = pieces.next().unwrap_or_default().trim();
                    if key.is_empty() {
                        continue;
                    }
                    let kind = if value.starts_with('"') || value.starts_with('\'') {
                        "string"
                    } else if value.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                        "number"
                    } else if value == "true" || value == "false" {
                        "boolean"
                    } else {
                        "any"
                    };
                    shape.push(format!("{key}: {kind}"));
                }
                if let Some(extra_at) = line.find(&format!("{unknown}:")) {
                    found.push((
                        this_line + extra_at,
                        "ERROR",
                        "10505001",
                        trace_rule("L2941", format!(
                            "Type '{{ {}; }}' is not assignable to type '{declared}'. Object literal may only specify known properties, and '{unknown}' does not exist in type '{declared}'.",
                            shape.join("; ")
                        )),
                    ));
                }
            }
        }
        found
    }
}

/// `Enum.Nope`：枚举没有该成员时参考侧报
/// `Property '<m>' does not exist on type 'typeof <E>'.`，锚在该成员
/// （`fixtures/ts-enum-member` 的 7:16）。
pub(in crate::build::stage::ets_checker) struct EnumMemberMissing;

impl ArktsRule for EnumMemberMissing {
    fn id(&self) -> &'static str {
        "ts-enum-member"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        // 枚举名 → 成员集合
        let mut enums: std::collections::HashMap<String, Vec<String>> = Default::default();
        let mut current: Option<String> = None;
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let head = trimmed.strip_prefix("export ").unwrap_or(trimmed);
            if let Some(rest) = head.strip_prefix("enum ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    enums.entry(name.clone()).or_default();
                    current = Some(name);
                }
                continue;
            }
            if let Some(name) = &current {
                if trimmed == "}" {
                    current = None;
                    continue;
                }
                let member: String = trimmed
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !member.is_empty() {
                    if let Some(list) = enums.get_mut(name) {
                        list.push(member);
                    }
                }
            }
        }
        if !enums.is_empty() {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("enum ") {
                    continue;
                }
                if trimmed.starts_with("//")
                    || trimmed.starts_with('*')
                    || trimmed.starts_with("/*")
                {
                    continue;
                }
                for (name, members) in &enums {
                    let needle = format!("{name}.");
                    // The name must start an identifier, not continue one: `VideoPixelFormat.`
                    // ends with `PixelFormat.`, and without this check `kI420 =
                    // VideoPixelFormat.kVideoPixelFormatI420` was read as a `PixelFormat` member.
                    let mut at = None;
                    let mut from = 0usize;
                    while let Some(found) = trimmed[from..].find(&needle) {
                        let position = from + found;
                        from = position + 1;
                        let boundary = trimmed[..position]
                            .chars()
                            .next_back()
                            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '$'));
                        if boundary {
                            at = Some(position);
                            break;
                        }
                    }
                    let Some(at) = at else {
                        continue;
                    };
                    let member: String = trimmed[at + needle.len()..]
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if member.is_empty() || members.contains(&member) {
                        continue;
                    }
                    // `XmaxEnvironment.ets` in a path or comment is a file name, not a member of
                    // the enum `XmaxEnvironment`.
                    let rest = trimmed[at + needle.len() + member.len()..].trim_start();
                    if rest.starts_with(".ets")
                        || rest.starts_with(".ts")
                        || rest.starts_with(".js")
                        || rest.starts_with(".json")
                    {
                        continue;
                    }
                    let indent = line.len() - trimmed.len();
                    found.push((
                        this_line + indent + at + needle.len(),
                        "ERROR",
                        "10505001",
                        trace_rule(
                            "L6391",
                            format!("Property '{member}' does not exist on type 'typeof {name}'."),
                        ),
                    ));
                }
            }
        }
        found
    }
}

/// 类里 `private` 声明的成员：类名 → 成员名集合。
///
/// 参考侧对类外访问报 `Property 'hidden' is private and only accessible within class 'Priv'.`
/// `class X …` 行里 `class ` 之后的名字。
fn rest_head(trimmed: &str) -> String {
    trimmed
        .strip_prefix("class ")
        .unwrap_or(trimmed)
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect()
}

/// 本文件里 `class <name> { … }` 的属性名（只看 `name:` 形态的行，够判定缺失成员用）。
fn class_property_names(index: &LineIndex<'_>, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    let mut depth = 0i32;
    for (_, line) in index.lines() {
        let trimmed = line.trim_start();
        if !inside {
            if let Some(rest) = trimmed.strip_prefix("class ") {
                let declared: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if declared == name {
                    inside = true;
                    depth = 0;
                }
            }
            continue;
        }
        depth += line.matches('{').count() as i32;
        depth -= line.matches('}').count() as i32;
        if depth <= 0 && line.contains('}') {
            break;
        }
        if let Some(colon) = trimmed.find(':') {
            let candidate = trimmed[..colon].trim();
            if !candidate.is_empty()
                && candidate
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
                && !candidate.starts_with("constructor")
            {
                out.push(candidate.to_string());
            }
        }
    }
    out
}

fn private_members(
    program: &Program<'_>,
) -> (
    std::collections::HashMap<String, std::collections::HashSet<String>>,
    std::collections::HashMap<String, std::collections::HashSet<String>>,
) {
    struct Collect(
        std::collections::HashMap<String, std::collections::HashSet<String>>,
        std::collections::HashMap<String, std::collections::HashSet<String>>,
    );
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                let set = self.0.entry(id.name.to_string()).or_default();
                for element in &it.body.body {
                    let (key, accessibility) = match element {
                        ClassElement::PropertyDefinition(property) => {
                            (&property.key, property.accessibility)
                        }
                        ClassElement::MethodDefinition(method) => {
                            (&method.key, method.accessibility)
                        }
                        _ => continue,
                    };
                    if accessibility == Some(oxc_ast::ast::TSAccessibility::Protected) {
                        if let Some(name) = key.static_name() {
                            self.1
                                .entry(id.name.to_string())
                                .or_default()
                                .insert(name.to_string());
                        }
                        continue;
                    }
                    if accessibility != Some(oxc_ast::ast::TSAccessibility::Private) {
                        continue;
                    }
                    if let Some(name) = key.static_name() {
                        set.insert(name.to_string());
                    }
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect(Default::default(), Default::default());
    collect.visit_program(program);
    (collect.0, collect.1)
}

/// 去掉成员前的修饰符（`public` / `private` / `protected` / `static` / `readonly` /
/// `override` / `async`），返回成员自身所在的后缀。
fn strip_member_modifiers(line: &str) -> &str {
    let mut rest = line.trim_start();
    loop {
        let mut stripped = false;
        for modifier in [
            "public",
            "private",
            "protected",
            "static",
            "readonly",
            "override",
            "async",
        ] {
            if let Some(tail) = rest.strip_prefix(modifier) {
                if tail.starts_with(|c: char| c.is_whitespace()) {
                    rest = tail.trim_start();
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            return rest;
        }
    }
}

/// 这一行是不是一个类声明的开头（`class X {` / `export class X<T> {` /
/// `export default abstract class X {`）。
fn is_class_declaration(line: &str) -> bool {
    strip_declaration_modifiers(line).starts_with("class ")
}
