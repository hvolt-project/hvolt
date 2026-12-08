//! typed AST 底座（`--features syntax`）：early 路径那六条规则由 `crate::syntax` 的树回答。
//!
//! ## 唯一底座（X4 全量版，2026-12-06）
//!
//! 从 P7/CMIG 起这个文件是 early 六条规则的**生产**实现；`text/{arkui_page,sendable}.rs`
//! 的文本扫描在 2026-12-06 的 X4 全量版整份退役（`EarlyRules::text` 与 `text/` 353 行一起
//! 删除）。删除前，两份底座在整份 `.ets` 语料（1759 个文件）与 6 个 hard-blocked fixture 上
//! 已被 `typed_base_gate` 的对拍门禁逐条钉成同一组 `(码, 锚点, 消息)`；删除后同一组门禁
//! 改写为「树 vs golden」单底座形态（`FRONTEND-OXC-SURVEY.md:44` 的预告）。
//!
//! 没有 `syntax` 特性时（`--no-default-features`）这个文件整个不参与编译，
//! [`super::early_rules`] 返回空读数并记 `no_tree` —— 「树没答」不等于「没有违规」，
//! 与 `reuse_attribute_violations_from_tree` 同一条口径。
//!
//! ## 口径
//!
//! 树这一侧的读法从立面问（`Decorations` / `Declarations` / `StatementShape` / `ExprTree` /
//! `Sites`），锚点仍是 `TextFinding` 的字节偏移，行列仍由 `text_diags` 统一换算。
//!
//! 树解析不出来（PEG 失败）或树上带恢复区（`SyntaxTree::errors` 非空）时返回 `None`。

use std::collections::HashSet;

use super::{EarlyRules, TextFinding};
use crate::syntax::ast::{AtomKind, ExprTree, Item, ItemKind, StatementShape, SyntaxTree, Ty};
use crate::syntax::query::decl::Declarations;
use crate::syntax::query::decorators::Decorations;
use crate::syntax::query::lite::LiteTypes;
use crate::syntax::query::sites::Sites;

/// 六条规则的读法共用的消息串。逐字节抄自参考侧输出；退役的文本底座
/// `text/{arkui_page,sendable}.rs` 用的是同一批串（对拍门禁曾比的就是这三元组
/// `(码, 锚点, 消息)`）。
const BUILD_ONE_ROOT: &str = "In an '@Entry' decorated component, the 'build' method can have only one root node, which must be a container component.";
const DECORATORS_INVALID: &str = "Decorators are not valid here.";
const ENTRY_STRUCT_ONLY: &str = "The '@Entry' decorator can only be used with 'struct'.";
const SENDABLE_FUNCTION_DECORATOR: &str = "Only \"@Sendable\" decorator can be used on \"Sendable\" function (arkts-sendable-function-decorator)";
const SENDABLE_TYPEALIAS_DECORATOR: &str = "Only \"@Sendable\" decorator can be used on \"Sendable\" typeAlias (arkts-sendable-typealias-decorator)";
const FUNCTION_ONE_DECORATOR: &str = "A function can only be decorated by one of the '@AnimatableExtend', '@Builder', '@Extend', '@Styles', '@Concurrent' and '@Sendable'.";
const SENDABLE_ASSIGNMENT: &str = "Only \"Sendable\" function or \"Sendable\" typeAlias object can be assigned to \"Sendable\" typeAlias (arkts-sendable-function-assignment)";
const SENDABLE_CAPTURE: &str = "Only imported variables can be captured by \"Sendable\" function (arkts-sendable-function-imported-variables)";
const SENDABLE_PROPERTY: &str =
    "The property of \"Sendable\" function is limited (arkts-sendable-function-property)";

/// 六条规则的树侧读数；`None` = 这份源码没有可用的树（解析失败或带恢复区）。
pub(super) fn early_rules_from_tree(source: &str) -> Option<EarlyRules> {
    let tree = SyntaxTree::parse(source).ok()?;
    if !tree.errors().is_empty() {
        return None;
    }
    let base = TypedBase { source, tree };
    Some(EarlyRules {
        sendable_only_decorator: base.sendable_only_decorator(),
        sendable_function_assignment: base.sendable_function_assignment(),
        sendable_function_capture: base.sendable_function_capture(),
        sendable_function_property: base.sendable_function_property(),
        ui_build_with_return: base.ui_build_with_return(),
        entry_on_non_struct: base.entry_on_non_struct(),
    })
}

struct TypedBase<'a> {
    source: &'a str,
    tree: SyntaxTree,
}

impl TypedBase<'_> {
    /// #32 `build(): T` 且 `T` 不是 `void`。
    ///
    /// 原先的文本版从行文本里取「`):` 之后的第一个标识符」与 `{` 的位置（那一份已于
    /// 2026-12-01 拆除，stage-retire 批：它的 fixture 走主路径，语料上触发 0 次）；树这一侧对应
    /// `Member::return_type()`（返回类型）与 `Member::return_type_span()`（`: T` 的区间）——
    /// 之后跳过空白就是体 `{`，锚点与参考侧一样是 `{` 之后那个字节（`brace + 1`）。
    ///
    /// 判据仍是「返回类型非 `void`」这条代理，不是主路径的真判据
    /// （`checker/class_rules.rs` 的 `body.nodes > 1`）：本批只换底座，不换判据
    /// （文本底座那一份已于 2026-12-01 拆除，stage-retire 批；树这一份保留，是这条规则的
    /// 唯一实现）。
    fn ui_build_with_return(&self) -> Vec<TextFinding> {
        let declarations = Declarations::of(&self.tree);
        let mut found: Vec<TextFinding> = Vec::new();
        for entry in declarations.entries() {
            let Some(member) = entry.member("build") else {
                continue;
            };
            let Some(return_type) = member.return_type() else {
                continue;
            };
            if first_identifier(&return_type) == "void" {
                continue;
            }
            let Some((_, after_type)) = member.return_type_span() else {
                continue;
            };
            // 返回类型之后（同一层）再没有别的 token：跳空白即到体 `{`。
            let Some(brace) = self.source[after_type..]
                .find('{')
                .map(|at| after_type + at)
            else {
                continue;
            };
            found.push((
                Some(brace + 1),
                "ERROR",
                "10905210",
                BUILD_ONE_ROOT.to_string(),
            ));
        }
        found
    }

    /// #33 `entry_on_non_struct_text`（`_text` 是历史函数名，文本实现已于 X4 全量版退役）：
    /// `@Entry` 挂在非 `struct` 的声明上。
    ///
    /// 原文本版看「`@Entry` 之后第一条非 `@` 非空行是不是以 `struct ` 开头」；树这一侧直接问
    /// `Decorations::named("Entry").anchor().declaration_kind()`，`Component` / `Struct` 以外
    /// 一律是违规。锚点是 `@` 与 `@` 的下一个字节（参考侧 16:1 / 16:2）。
    fn entry_on_non_struct(&self) -> Vec<TextFinding> {
        let decorations = Decorations::of(&self.tree);
        let mut found: Vec<TextFinding> = Vec::new();
        for decoration in decorations.named("Entry") {
            if matches!(
                decoration.anchor().declaration_kind(),
                Some(ItemKind::Component) | Some(ItemKind::Struct)
            ) {
                continue;
            }
            let at = decoration.start();
            found.push((
                Some(at),
                "ERROR",
                "10505001",
                DECORATORS_INVALID.to_string(),
            ));
            found.push((
                Some(at + 1),
                "ERROR",
                "10905337",
                ENTRY_STRUCT_ONLY.to_string(),
            ));
        }
        found
    }

    /// #36 `sendable_only_decorator_text`（历史函数名，文本实现已退役）：`@Sendable` 与别的
    /// 装饰器同时挂在一个 `function` / `type` 上。
    ///
    /// 原文本版的「装饰器块」是逐行累加出来的（空行、非 `@` 行都会清块），树这一侧用
    /// `Decorations::of_anchor`：同一个 anchor 上的装饰器是**精确集合**，没有块启发式
    /// （那正是这条规则当初要文本化的原因）。锚点是那个「别的装饰器」的 `@`。
    fn sendable_only_decorator(&self) -> Vec<TextFinding> {
        let decorations = Decorations::of(&self.tree);
        let mut found: Vec<TextFinding> = Vec::new();
        let mut seen: Vec<(usize, usize)> = Vec::new();
        for hit in decorations.named("Sendable") {
            let anchor = hit.anchor().span();
            if seen.contains(&anchor) {
                continue;
            }
            seen.push(anchor);
            let (code, message, also_one_decorator) = match hit.anchor().declaration_kind() {
                Some(ItemKind::ArktsFunction) => ("10605173", SENDABLE_FUNCTION_DECORATOR, true),
                Some(ItemKind::TypeAlias) => ("10605174", SENDABLE_TYPEALIAS_DECORATOR, false),
                // `@Sendable` 挂在 class / struct 上不是这条规则的判据（文本版要求块后面
                // 那一行以 `function ` 或 `type ` 开头）。
                _ => continue,
            };
            for other in decorations.of_anchor(anchor) {
                if other.name() == Some("Sendable") {
                    continue;
                }
                let at = other.start();
                found.push((Some(at), "ERROR", code, message.to_string()));
                found.push((
                    Some(at),
                    "ERROR",
                    "10505001",
                    DECORATORS_INVALID.to_string(),
                ));
                if also_one_decorator {
                    found.push((
                        Some(at),
                        "ERROR",
                        "10905117",
                        FUNCTION_ONE_DECORATOR.to_string(),
                    ));
                }
            }
        }
        found
    }

    /// #40 `sendable_function_assignment_text`：`@Sendable type X = …` 的别名被一个箭头函数
    /// 初始化。
    ///
    /// 别名表从 `@Sendable` + `ItemKind::TypeAlias` 的 anchor 名字读；赋值点从
    /// `Declarator::{type_annotation, initializer}` 读（初始化器是 `AtomKind::ArrowFunction`）。
    /// 锚点是绑定名（`Declarator::start()`），与已退役的文本版从 `:` 往前找词首同一个字节。
    fn sendable_function_assignment(&self) -> Vec<TextFinding> {
        let decorations = Decorations::of(&self.tree);
        let aliases: HashSet<String> = decorations
            .named("Sendable")
            .filter(|hit| hit.anchor().declaration_kind() == Some(ItemKind::TypeAlias))
            .filter_map(|hit| hit.anchor().name().map(str::to_owned))
            .collect();
        if aliases.is_empty() {
            return Vec::new();
        }
        let declarations = Declarations::of(&self.tree);
        let mut found: Vec<TextFinding> = Vec::new();
        for entry in declarations.entries() {
            if entry.kind() != ItemKind::LexicalDeclaration {
                continue;
            }
            for declarator in entry.item().declarators() {
                let Some(annotation) = declarator.type_annotation() else {
                    continue;
                };
                if !aliases.contains(annotation.text().trim()) {
                    continue;
                }
                let Some(initializer) = declarator.initializer() else {
                    continue;
                };
                let is_arrow = initializer
                    .tree()
                    .atom()
                    .and_then(|atom| atom.kind())
                    .is_some_and(|kind| kind == AtomKind::ArrowFunction);
                if !is_arrow {
                    continue;
                }
                found.push((
                    Some(declarator.start()),
                    "ERROR",
                    "10605176",
                    SENDABLE_ASSIGNMENT.to_string(),
                ));
            }
        }
        found
    }

    /// #41 `sendable_function_capture_text`：`@Sendable function` 体内引用本文件顶层
    /// `const` / `let`。
    ///
    /// 原文本版靠解花括号数圈出函数体、再按词边界扫名字；树这一侧问
    /// `Sites::uses_in(函数声明的区间)`，每一个出现点带着它**解析到的声明区间**，与
    /// `Declarations::module_scope()` 里 `LexicalDeclaration` 的 declarator 区间取交集 ——
    /// 「捕获了本文件变量」因此是一条解析结果，不是一次文本匹配。
    fn sendable_function_capture(&self) -> Vec<TextFinding> {
        let decorations = Decorations::of(&self.tree);
        let functions: Vec<(usize, usize)> = decorations
            .named("Sendable")
            .filter(|hit| hit.anchor().declaration_kind() == Some(ItemKind::ArktsFunction))
            .map(|hit| hit.anchor().span())
            .collect();
        if functions.is_empty() {
            return Vec::new();
        }
        let declarations = Declarations::of(&self.tree);
        let locals: HashSet<(usize, usize)> = declarations
            .module_scope()
            .filter(|entry| entry.kind() == ItemKind::LexicalDeclaration)
            .flat_map(|entry| {
                entry
                    .item()
                    .declarators()
                    .map(|declarator| declarator.span())
                    .collect::<Vec<_>>()
            })
            .collect();
        if locals.is_empty() {
            return Vec::new();
        }
        let Ok(lite) = LiteTypes::new(self.source) else {
            return Vec::new();
        };
        let sites = Sites::of(&lite);
        let mut found: Vec<TextFinding> = Vec::new();
        let mut seen: HashSet<(usize, usize)> = HashSet::new();
        for body in functions {
            for site in sites.uses_in(body) {
                let Some(resolved) = site.resolved() else {
                    continue;
                };
                if !locals.contains(&resolved) {
                    continue;
                }
                if !seen.insert(site.span()) {
                    continue;
                }
                found.push((
                    Some(site.span().0),
                    "ERROR",
                    "10605172",
                    SENDABLE_CAPTURE.to_string(),
                ));
            }
        }
        found
    }

    /// #42 `sendable_function_property_text`：`@Sendable function f` 之后 `f.x = …`。
    ///
    /// 原文本版扫「以 `f.` 开头且含 `=` 的行」；树这一侧扫语句：表达式语句、`ExprTree::Assign`、
    /// 左侧的根原子是那个函数名、且至少一步是 `.成员`。锚点是语句起点，与文本版的行首同一个
    /// 字节。
    fn sendable_function_property(&self) -> Vec<TextFinding> {
        let decorations = Decorations::of(&self.tree);
        let names: HashSet<String> = decorations
            .named("Sendable")
            .filter(|hit| hit.anchor().declaration_kind() == Some(ItemKind::ArktsFunction))
            .filter_map(|hit| hit.anchor().name().map(str::to_owned))
            .collect();
        if names.is_empty() {
            return Vec::new();
        }
        let mut found: Vec<TextFinding> = Vec::new();
        walk_statements(self.tree.body(), &mut |item| {
            let Some(StatementShape::Expression(statement)) = item.statement_shape() else {
                return;
            };
            let Some(expression) = statement.expression() else {
                return;
            };
            let tree = expression.tree();
            let ExprTree::Assign(assignment) = &tree else {
                return;
            };
            let target = assignment.left();
            let Some(base) = target.leftmost_atom() else {
                return;
            };
            if !names.contains(base.text().as_str()) {
                return;
            }
            if !target
                .suffixes()
                .iter()
                .any(|step| step.member_name().is_some())
            {
                return;
            }
            found.push((
                Some(item.span().0),
                "ERROR",
                "10605178",
                SENDABLE_PROPERTY.to_string(),
            ));
        });
        found
    }
}

/// 返回类型「第一个标识符」：文本版是 `split(|c| !(c.is_alphanumeric() || c == '_'))` 的
/// 第一段，所以 `number[]` 答 `number`、`Column | undefined` 答 `Column`。
fn first_identifier(ty: &Ty) -> String {
    ty.text()
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect()
}

/// 本文件所有语句：模块级，加块 / 分支 / 循环 / `switch` 分支 / `try` 三段 / `label` /
/// `with` 的体，再加函数体。
///
/// 立面没有「所有语句」这条查询，递归只能写在这里；容器种类全部来自 `StatementShape` 的
/// 载荷（枚举 `match` 是穷尽的，新增一条语句规则时不会静默漏掉）。类方法体不在里面：
/// `Member` 没有体访问器，`fixtures/**` 里也没有一条 `@Sendable` 函数的属性赋值写在类方法体
/// 里（语料对拍门禁覆盖整份语料，覆盖不到的那一类会以「文本有、树没有」的差分暴露出来）。
fn walk_statements<I: Iterator<Item = Item>>(items: I, sink: &mut dyn FnMut(&Item)) {
    for item in items {
        sink(&item);
        match item.statement_shape() {
            Some(StatementShape::Block(block)) => walk_statements(block.items(), sink),
            Some(StatementShape::If(branch)) => {
                if let Some(then) = branch.consequent() {
                    walk_statements(std::iter::once(then), sink);
                }
                if let Some(otherwise) = branch.alternate() {
                    walk_statements(std::iter::once(otherwise), sink);
                }
            }
            Some(StatementShape::For(statement)) => {
                if let Some(body) = statement.body() {
                    walk_statements(std::iter::once(body), sink);
                }
            }
            Some(StatementShape::ForIn(statement)) => {
                if let Some(body) = statement.body() {
                    walk_statements(std::iter::once(body), sink);
                }
            }
            Some(StatementShape::While(statement)) => {
                if let Some(body) = statement.body() {
                    walk_statements(std::iter::once(body), sink);
                }
            }
            Some(StatementShape::DoWhile(statement)) => {
                if let Some(body) = statement.body() {
                    walk_statements(std::iter::once(body), sink);
                }
            }
            Some(StatementShape::Switch(statement)) => {
                for clause in statement.clauses() {
                    walk_statements(clause.statements(), sink);
                }
            }
            Some(StatementShape::Try(statement)) => {
                if let Some(block) = statement.block() {
                    walk_statements(std::iter::once(block), sink);
                }
                if let Some(handler) = statement.handler() {
                    if let Some(body) = handler.body() {
                        walk_statements(std::iter::once(body), sink);
                    }
                }
                if let Some(finalizer) = statement.finalizer() {
                    walk_statements(std::iter::once(finalizer), sink);
                }
            }
            Some(StatementShape::Labeled(statement)) => {
                if let Some(body) = statement.body() {
                    walk_statements(std::iter::once(body), sink);
                }
            }
            Some(StatementShape::With(statement)) => {
                if let Some(body) = statement.body() {
                    walk_statements(std::iter::once(body), sink);
                }
            }
            _ => {}
        }
        // 函数体是声明的一部分，不是语句形状的一部分。
        if matches!(item.kind(), ItemKind::Function | ItemKind::ArktsFunction) {
            walk_statements(item.block_items(), sink);
        }
    }
}
