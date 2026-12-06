//! AST collectors: one walk over a `&Program` (or one node) that gathers a fact — the
//! names, the members, the spans, the shapes.
//!
//! They return plain maps and sets. Nothing here decides a diagnostic; a criterion in
//! `misc` or a rule in `rules/` decides, using what these collected.

use super::super::*;

/// 装饰器名与「是不是属性访问头」：`@X` / `@X(…)` → `("X", false)`；`@a.X` / `@a.X(…)` →
/// `("a.X", true)`。参考侧的分类是纯文本的（`getText()` 去掉 `(…)` 再与名单比），所以属性
/// 访问头一律不算内建装饰器。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn decorator_name_and_flag(
    decorator: &Decorator<'_>,
) -> Option<(String, bool)> {
    let mut expression = &decorator.expression;
    while let Expression::CallExpression(call) = expression {
        expression = &call.callee;
    }
    let mut segments: Vec<&str> = Vec::new();
    let mut cursor = expression;
    loop {
        match cursor {
            Expression::StaticMemberExpression(member) => {
                segments.push(member.property.name.as_str());
                cursor = &member.object;
            }
            Expression::Identifier(name) => {
                segments.push(name.name.as_str());
                let dotted = segments.len() > 1;
                segments.reverse();
                return Some((segments.join("."), dotted));
            }
            _ => return None,
        }
    }
}

/// 装饰器的裸名：`@X` 与 `@X(…)` 都返回 `X`；`@a.X` / `@a.X(…)` 这类属性访问不是裸名，返回
/// `None`（参考侧的分类是纯文本的：`getText()` 去掉 `(…)` 后与名单比，属性访问头一律不算内建）。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn decorator_identifier<'a>(
    decorator: &Decorator<'a>,
) -> Option<&'a str> {
    let mut expression = &decorator.expression;
    while let Expression::CallExpression(call) = expression {
        expression = &call.callee;
    }
    match expression {
        Expression::Identifier(name) => Some(name.name.as_str()),
        _ => None,
    }
}

/// 每个类声明的方法名（不含属性）：给 `arkts-no-method-reassignment` 判定用。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn class_method_names(
    program: &Program<'_>,
) -> std::collections::HashMap<String, std::collections::HashSet<String>> {
    struct Collect(std::collections::HashMap<String, std::collections::HashSet<String>>);
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                let set = self.0.entry(id.name.to_string()).or_default();
                for element in &it.body.body {
                    if let ClassElement::MethodDefinition(method) = element {
                        if let Some(name) = method.key.static_name() {
                            set.insert(name.to_string());
                        }
                    }
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new());
    collect.visit_program(program);
    collect.0
}

/// `this.a.b` 这类链的路径文本（`this.` 之后的部分）：`a.b`。`this` 单独出现、或链根不是
/// `this` 时返回 `None`。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn this_path(
    expression: &Expression<'_>,
) -> Option<String> {
    let mut names: Vec<&str> = Vec::new();
    let mut cursor = expression;
    loop {
        match cursor {
            Expression::StaticMemberExpression(member) => {
                names.push(member.property.name.as_str());
                cursor = &member.object;
            }
            Expression::ThisExpression(_) => break,
            _ => return None,
        }
    }
    if names.is_empty() {
        return None;
    }
    names.reverse();
    Some(names.join("."))
}

/// 每个 struct 里「`static` 且不带任何装饰器」的属性名 —— 参考侧的 `regularStaticCollection`
/// （`validate_ui_syntax.js` 的 `setRegularStaticCollaction` 无装饰器分支 + V2 的
/// `staticPropertySet`）。方法（`MethodDefinition`）与 `static { }` 块不算属性。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn plain_static_members(
    program: &Program<'_>,
    source: &str,
) -> std::collections::HashMap<String, std::collections::HashSet<String>> {
    struct Collect<'s> {
        source: &'s str,
        found: std::collections::HashMap<String, std::collections::HashSet<String>>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                if declared_as_struct(self.source, id.span.start as usize) {
                    let mut names = std::collections::HashSet::new();
                    for element in &it.body.body {
                        let ClassElement::PropertyDefinition(property) = element else {
                            continue;
                        };
                        if !property.r#static || !property.decorators.is_empty() {
                            continue;
                        }
                        if let Some(name) = property.key.static_name() {
                            names.insert(name.to_string());
                        }
                    }
                    self.found.insert(id.name.to_string(), names);
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect {
        source,
        found: std::collections::HashMap::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// 本文件声明的每个 struct：名字、体、装饰器。
pub(in crate::build::stage::ets_checker) fn struct_decls(source: &str) -> Vec<StructDecl> {
    let masked = mask_literals(source);
    let bytes = masked.as_bytes();
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(at) = masked[from..].find("struct") {
        let keyword = from + at;
        from = keyword + "struct".len();
        if keyword > 0 && is_ident_byte(bytes[keyword - 1]) {
            continue;
        }
        let after = &masked[from..];
        let trimmed = after.trim_start();
        let name: String = trimmed.chars().take_while(|c| is_ident_char(*c)).collect();
        if name.is_empty() {
            continue;
        }
        let name_start = from + (after.len() - trimmed.len());
        let Some(brace_at) = masked[name_start + name.len()..].find('{') else {
            continue;
        };
        let open = name_start + name.len() + brace_at;
        let Some(close) = matching_brace(&masked, open) else {
            continue;
        };
        // 装饰器写在 `export` 上面：`export struct` / `export default struct` 要从声明的
        // 第一个词往回找，不能只从 `struct` 关键字往回找（否则 `export struct` 一段装饰器
        // 全丢，整个 struct 被当成非组件）。
        let line_start = masked[..keyword].rfind('\n').map_or(0, |at| at + 1);
        let mut head = masked[line_start..keyword].trim_end();
        while let Some(rest) = ["export", "default", "declare"]
            .iter()
            .find_map(|word| head.strip_suffix(word))
        {
            head = rest.trim_end();
        }
        let decl_start = line_start + head.len();
        let decorators = decorators_before(&masked, decl_start)
            .map(|list| list.into_iter().map(|(_, name)| name).collect())
            .unwrap_or_default();
        out.push(StructDecl { name, decorators });
        from = close;
    }
    out
}

/// `range` 内所有 `Child(…)` 形态的子组件构造（`Child` 限于本文件声明的 struct）。
pub(in crate::build::stage::ets_checker) fn child_calls(
    masked: &str,
    range: (usize, usize),
    names: &std::collections::HashSet<String>,
) -> Vec<ChildCall> {
    let bytes = masked.as_bytes();
    let mut out = Vec::new();
    let mut index = range.0;
    while index < range.1 && index < bytes.len() {
        let byte = bytes[index];
        if !(byte.is_ascii_alphabetic() || byte == b'_') {
            index += 1;
            continue;
        }
        if index > 0 && (is_ident_byte(bytes[index - 1]) || bytes[index - 1] == b'.') {
            index += 1;
            continue;
        }
        let start = index;
        let mut cursor = index;
        while cursor < bytes.len() && is_ident_byte(bytes[cursor]) {
            cursor += 1;
        }
        let name = &masked[start..cursor];
        if !names.contains(name) || bytes.get(cursor) != Some(&b'(') {
            index = cursor.max(start + 1);
            continue;
        }
        // `new Child(…)` 是类实例化，不是组件构造。
        let before = masked[..start].trim_end();
        if before.ends_with("new")
            && !before[..before.len() - "new".len()]
                .chars()
                .next_back()
                .is_some_and(is_ident_char)
        {
            index = cursor;
            continue;
        }
        let open = cursor;
        let Some(close) = matching_paren(masked, open) else {
            break;
        };
        out.push(ChildCall {
            name: name.to_string(),
            start,
            paren: (open, close),
        });
        index = close + 1;
    }
    out
}

#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn struct_facts(
    program: &Program<'_>,
    source: &str,
) -> std::collections::HashMap<String, StructFacts> {
    struct Collect<'s> {
        source: &'s str,
        found: std::collections::HashMap<String, StructFacts>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                if declared_as_struct(self.source, id.span.start as usize) {
                    let decorators: std::collections::HashSet<String> = it
                        .decorators
                        .iter()
                        .filter_map(|decorator| decorator_identifier(decorator))
                        .map(|name| name.to_string())
                        .collect();
                    let mut computed_getters = std::collections::HashSet::new();
                    for element in &it.body.body {
                        let ClassElement::MethodDefinition(method) = element else {
                            continue;
                        };
                        if method.kind != MethodDefinitionKind::Get
                            || !method.decorators.iter().any(|decorator| {
                                decorator_identifier(decorator) == Some("Computed")
                            })
                        {
                            continue;
                        }
                        if let Some(name) = method.key.static_name() {
                            computed_getters.insert(name.to_string());
                        }
                    }
                    let parent_type = if decorators.contains("Component")
                        && decorators.contains("Reusable")
                    {
                        Some(2)
                    } else if decorators.contains("Component") && !decorators.contains("Reusable") {
                        Some(0)
                    } else if decorators.contains("ComponentV2")
                        && decorators.contains("ReusableV2")
                    {
                        Some(3)
                    } else if decorators.contains("ComponentV2")
                        && !decorators.contains("ReusableV2")
                    {
                        Some(1)
                    } else {
                        None
                    };
                    self.found.insert(
                        id.name.to_string(),
                        StructFacts {
                            decorators,
                            computed_getters,
                            parent_type,
                        },
                    );
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect {
        source,
        found: std::collections::HashMap::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// 一条语句是不是以「组件调用」开头：`Text('x')`、`Text('x').fontSize(1)` 都返回 `Text` 的
/// 起点；`this.foo()`、`obj.method()`、`if (…)` 返回 `None`。这正是逐行扫描里「行首是
/// `标识符(`」那条判据在树上的写法。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn statement_component_call(
    expression: &Expression<'_>,
) -> Option<(usize, String)> {
    let mut cursor = expression;
    loop {
        let Expression::CallExpression(call) = cursor else {
            return None;
        };
        match &call.callee {
            Expression::Identifier(id) => {
                return Some((id.span.start as usize, id.name.to_string()))
            }
            Expression::StaticMemberExpression(member) => cursor = &member.object,
            _ => return None,
        }
    }
}

/// 一次调用（组件块）的组件名与起点：callee 链一直剥到最内层的标识符。`Image(…) { … }` 的
/// callee 就是 `Image`；带属性链的写法（`Column(…).width(1) { … }`）在 [`UiView`] 里根本
/// 不存在（链尾子块被 `rewrite_chain_blocks` 搬动时视图直接放弃）。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn callee_component_name(
    callee: &Expression<'_>,
) -> Option<(usize, String)> {
    let mut cursor = callee;
    loop {
        match cursor {
            Expression::Identifier(id) => {
                return Some((id.span.start as usize, id.name.to_string()))
            }
            Expression::StaticMemberExpression(member) => cursor = &member.object,
            Expression::CallExpression(call) => cursor = &call.callee,
            _ => return None,
        }
    }
}

/// `this.X!!` 里的 `X`：值必须是恰好两层非空断言，里面是 `this.X`。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn this_double_non_null(
    expression: &Expression<'_>,
) -> Option<String> {
    let Expression::TSNonNullExpression(first) = expression else {
        return None;
    };
    let Expression::TSNonNullExpression(second) = &first.expression else {
        return None;
    };
    match &second.expression {
        Expression::StaticMemberExpression(member)
            if matches!(&member.object, Expression::ThisExpression(_)) =>
        {
            Some(member.property.name.to_string())
        }
        _ => None,
    }
}

/// 值是不是「标识符或属性链 + 后缀 `!!`」。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn double_non_null_value(
    expression: &Expression<'_>,
) -> bool {
    let Expression::TSNonNullExpression(first) = expression else {
        return false;
    };
    let Expression::TSNonNullExpression(second) = &first.expression else {
        return false;
    };
    matches!(
        &second.expression,
        Expression::Identifier(_) | Expression::StaticMemberExpression(_)
    )
}

/// `Toggle({ type: ToggleType.Switch })` 里 `ToggleType.` 后面那个名字。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn toggle_kind(
    object: &ObjectExpression<'_>,
) -> Option<String> {
    for property in &object.properties {
        let ObjectPropertyKind::ObjectProperty(property) = property else {
            continue;
        };
        let Expression::StaticMemberExpression(member) = &property.value else {
            continue;
        };
        if !matches!(&member.object, Expression::Identifier(name) if name.name.as_str() == "ToggleType")
        {
            continue;
        }
        return Some(member.property.name.to_string());
    }
    None
}

/// Locals declared `: any`/`: unknown`, or initialised from an `as any` assertion.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn any_typed_locals(
    program: &Program<'_>,
) -> std::collections::HashSet<String> {
    struct Collect(std::collections::HashSet<String>);
    impl<'a> Visit<'a> for Collect {
        fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
            let annotated = it
                .id
                .type_annotation
                .as_ref()
                .map(|annotation| {
                    matches!(
                        annotation.type_annotation,
                        TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_)
                    )
                })
                .unwrap_or(false);
            let asserted = matches!(
                &it.init,
                Some(Expression::TSAsExpression(assertion))
                    if matches!(
                        assertion.type_annotation,
                        TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_)
                    )
            );
            if annotated || asserted {
                if let oxc_ast::ast::BindingPatternKind::BindingIdentifier(identifier) = &it.id.kind
                {
                    self.0.insert(identifier.name.to_string());
                }
            }
            oxc_ast_visit::walk::walk_variable_declarator(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashSet::new());
    collect.visit_program(program);
    collect.0
}

/// 带剩余参数的函数名。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn functions_with_rest(
    program: &Program<'_>,
) -> std::collections::HashSet<String> {
    struct Collect(std::collections::HashSet<String>);
    impl<'a> Visit<'a> for Collect {
        fn visit_function(
            &mut self,
            it: &oxc_ast::ast::Function<'a>,
            flags: oxc_syntax::scope::ScopeFlags,
        ) {
            let has_rest = it.params.rest.is_some();
            if has_rest {
                if let Some(id) = &it.id {
                    self.0.insert(id.name.to_string());
                }
            }
            oxc_ast_visit::walk::walk_function(self, it, flags);
        }
    }
    let mut collect = Collect(std::collections::HashSet::new());
    collect.visit_program(program);
    collect.0
}

/// Declarations of the same name in one file. ArkTS refuses the merge
/// (`arkts-no-decl-merging`, 10605103 at each declaration's start — measured 1:1 and 5:1 of
/// `fixtures/type-declaration-merge` with two `interface Bag` blocks).
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn declaration_merges(
    program: &Program<'_>,
) -> Vec<(String, usize)> {
    struct Collect(std::collections::HashMap<String, Vec<usize>>);
    impl<'a> Visit<'a> for Collect {
        fn visit_ts_interface_declaration(
            &mut self,
            it: &oxc_ast::ast::TSInterfaceDeclaration<'a>,
        ) {
            self.0
                .entry(it.id.name.to_string())
                .or_default()
                .push(it.span.start as usize);
            oxc_ast_visit::walk::walk_ts_interface_declaration(self, it);
        }
        fn visit_class(&mut self, it: &oxc_ast::ast::Class<'a>) {
            if let Some(id) = &it.id {
                self.0
                    .entry(id.name.to_string())
                    .or_default()
                    .push(it.span.start as usize);
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
        fn visit_ts_type_alias_declaration(
            &mut self,
            it: &oxc_ast::ast::TSTypeAliasDeclaration<'a>,
        ) {
            self.0
                .entry(it.id.name.to_string())
                .or_default()
                .push(it.span.start as usize);
            oxc_ast_visit::walk::walk_ts_type_alias_declaration(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new());
    collect.visit_program(program);
    let mut found: Vec<(String, usize)> = Vec::new();
    for (name, declarations) in collect.0 {
        if declarations.len() > 1 {
            for at in declarations {
                found.push((name.clone(), at));
            }
        }
    }
    found.sort_unstable_by_key(|(_, at)| *at);
    found
}

/// Names of the enums this file declares.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn enum_names(
    program: &Program<'_>,
) -> std::collections::HashSet<String> {
    struct Collect(std::collections::HashSet<String>);
    impl<'a> Visit<'a> for Collect {
        fn visit_ts_enum_declaration(&mut self, it: &oxc_ast::ast::TSEnumDeclaration<'a>) {
            self.0.insert(it.id.name.to_string());
            oxc_ast_visit::walk::walk_ts_enum_declaration(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashSet::new());
    collect.visit_program(program);
    collect.0
}

/// Declared parameter types of each class method in this file, keyed `Class.method`.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn method_parameter_types(
    program: &Program<'_>,
) -> std::collections::HashMap<String, Vec<String>> {
    struct Collect(std::collections::HashMap<String, Vec<String>>);
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                for element in &it.body.body {
                    let ClassElement::MethodDefinition(method) = element else {
                        continue;
                    };
                    let Some(name) = method.key.static_name() else {
                        continue;
                    };
                    let spelled: Vec<String> = method
                        .value
                        .params
                        .items
                        .iter()
                        .map(|parameter| {
                            let Some(annotation) = parameter
                                .pattern
                                .type_annotation
                                .as_ref()
                                .map(|it| &it.type_annotation)
                            else {
                                return "_".to_string();
                            };
                            match annotation {
                                TSType::TSNumberKeyword(_) => "number".to_string(),
                                TSType::TSStringKeyword(_) => "string".to_string(),
                                TSType::TSBooleanKeyword(_) => "boolean".to_string(),
                                _ => "_".to_string(),
                            }
                        })
                        .collect();
                    if spelled.iter().any(|spelling| spelling != "_") {
                        self.0.insert(format!("{}.{}", id.name, name), spelled);
                    }
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new());
    collect.visit_program(program);
    collect.0
}

/// Property types of each interface this file declares, for the ones spelled with a primitive:
/// `interface Holder { count: number }` → `Holder.count = "number"`.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn interface_member_types(
    program: &Program<'_>,
) -> std::collections::HashMap<String, std::collections::HashMap<String, String>> {
    struct Collect(std::collections::HashMap<String, std::collections::HashMap<String, String>>);
    impl<'a> Visit<'a> for Collect {
        fn visit_ts_interface_declaration(
            &mut self,
            it: &oxc_ast::ast::TSInterfaceDeclaration<'a>,
        ) {
            let mut types = std::collections::HashMap::new();
            for element in &it.body.body {
                // Methods count as members too: a signature-only interface (Uint8Array, Map) names
                // its whole surface this way, so skipping them reported every call as a missing
                // property.
                if let oxc_ast::ast::TSSignature::TSMethodSignature(method) = element {
                    if let PropertyKey::StaticIdentifier(name) = &method.key {
                        types.insert(name.name.to_string(), "object".to_string());
                    }
                    continue;
                }
                let oxc_ast::ast::TSSignature::TSPropertySignature(property) = element else {
                    continue;
                };
                let PropertyKey::StaticIdentifier(name) = &property.key else {
                    continue;
                };
                let Some(annotation) = &property.type_annotation else {
                    continue;
                };
                // 成员类型只对三种字面量类型做值比较，但**成员本身**要收录：漏掉
                // 非原始类型的成员，`{ inner: … }`、`{ icon: $r(…) }` 会被判成「属性不存在」
                // （`fixtures/shorthand-property` 的 68:30、`fixtures/same-name-with-resource`
                // 的 11:40，两处参考侧都无诊断）。
                let spelling = match &annotation.type_annotation {
                    TSType::TSNumberKeyword(_) => "number",
                    TSType::TSStringKeyword(_) => "string",
                    TSType::TSBooleanKeyword(_) => "boolean",
                    _ => "object",
                };
                types.insert(name.name.to_string(), spelling.to_string());
            }
            self.0.insert(it.id.name.to_string(), types);
            oxc_ast_visit::walk::walk_ts_interface_declaration(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new());
    collect.visit_program(program);
    // `interface Derived extends Base` 继承来的成员也要算进 `Derived`
    // （`fixtures/ts-interface-extends-interface` 的参考侧 exit=0）。
    let mut parents: std::collections::HashMap<String, Vec<String>> = Default::default();
    struct Parents<'p>(&'p mut std::collections::HashMap<String, Vec<String>>);
    impl<'a> Visit<'a> for Parents<'_> {
        fn visit_ts_interface_declaration(
            &mut self,
            it: &oxc_ast::ast::TSInterfaceDeclaration<'a>,
        ) {
            let mut names = Vec::new();
            for heritage in &it.extends {
                if let oxc_ast::ast::Expression::Identifier(id) = &heritage.expression {
                    names.push(id.name.to_string());
                }
            }
            if !names.is_empty() {
                self.0.insert(it.id.name.to_string(), names);
            }
            oxc_ast_visit::walk::walk_ts_interface_declaration(self, it);
        }
    }
    let mut parents_collect = Parents(&mut parents);
    parents_collect.visit_program(program);
    for _ in 0..8 {
        let snapshot = collect.0.clone();
        for (name, list) in &parents {
            for parent in list {
                let Some(inherited) = snapshot.get(parent).cloned() else {
                    continue;
                };
                let entry = collect.0.entry(name.clone()).or_default();
                for (member, spelling) in inherited {
                    entry.entry(member).or_insert(spelling);
                }
            }
        }
    }
    collect.0
}

/// Names of the structs decorated `@ComponentV2`: the V2-only decorators belong to those.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn v2_classes(
    program: &Program<'_>,
) -> std::collections::HashSet<String> {
    struct Collect(std::collections::HashSet<String>);
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            let v2 = it.decorators.iter().any(|decorator| {
                matches!(&decorator.expression, Expression::Identifier(name) if name.name.as_str() == "ComponentV2")
            });
            if v2 {
                if let Some(id) = &it.id {
                    self.0.insert(id.name.to_string());
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashSet::new());
    collect.visit_program(program);
    collect.0
}

/// Classes decorated with `@ObservedV2`.
///
/// A V2-only member decorator is legal inside one of these, so `10905338` must not answer
/// for it (the reference says nothing at `fixtures/computed-on-property`).
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn observed_v2_classes(
    program: &Program<'_>,
) -> std::collections::HashSet<String> {
    struct Collect(std::collections::HashSet<String>);
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            let v2 = it.decorators.iter().any(|decorator| {
                matches!(&decorator.expression, Expression::Identifier(name) if name.name.as_str() == "ObservedV2")
            });
            if v2 {
                if let Some(id) = &it.id {
                    self.0.insert(id.name.to_string());
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashSet::new());
    collect.visit_program(program);
    collect.0
}

/// Names of the `struct`s this file declares, whatever decorators they carry. The masked view
/// turns `struct X` into `class X`, so the keyword is read back from the file's own text.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn struct_names(
    program: &Program<'_>,
    source: &str,
) -> std::collections::HashSet<String> {
    struct Collect<'s> {
        source: &'s str,
        found: std::collections::HashSet<String>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                if self.source[..id.span.start as usize]
                    .trim_end()
                    .ends_with("struct")
                {
                    self.found.insert(id.name.to_string());
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect {
        source,
        found: std::collections::HashSet::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// Names of the structs that carry `@Entry`: a page cannot take a `@Link`
/// (measured 6:9 of `fixtures/ui-static-state`).
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn entry_classes(
    program: &Program<'_>,
) -> std::collections::HashSet<String> {
    struct Collect(std::collections::HashSet<String>);
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            let entry = it.decorators.iter().any(|decorator| {
                matches!(&decorator.expression, Expression::Identifier(name) if name.name.as_str() == "Entry")
            });
            if entry {
                if let Some(id) = &it.id {
                    self.0.insert(id.name.to_string());
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashSet::new());
    collect.visit_program(program);
    collect.0
}

/// Members each interface declares with `?`: these are not required in a literal
/// (`fixtures/type-optional-member`).
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn optional_members(
    program: &Program<'_>,
) -> std::collections::HashMap<String, std::collections::HashSet<String>> {
    struct Collect(std::collections::HashMap<String, std::collections::HashSet<String>>);
    impl<'a> Visit<'a> for Collect {
        fn visit_ts_interface_declaration(
            &mut self,
            it: &oxc_ast::ast::TSInterfaceDeclaration<'a>,
        ) {
            let mut optional = std::collections::HashSet::new();
            for element in &it.body.body {
                let oxc_ast::ast::TSSignature::TSPropertySignature(property) = element else {
                    continue;
                };
                let PropertyKey::StaticIdentifier(name) = &property.key else {
                    continue;
                };
                if property.optional {
                    optional.insert(name.name.to_string());
                }
            }
            if !optional.is_empty() {
                self.0.insert(it.id.name.to_string(), optional);
            }
            oxc_ast_visit::walk::walk_ts_interface_declaration(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new());
    collect.visit_program(program);
    collect.0
}

/// Members each class of this file declares `static`: reaching one through `this` is a mistake the
/// reference names, with the fix in the message (measured 10:20 of `fixtures/ui-static-state`).
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn static_members(
    program: &Program<'_>,
) -> std::collections::HashMap<String, std::collections::HashSet<String>> {
    struct Collect(std::collections::HashMap<String, std::collections::HashSet<String>>);
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                let set = self.0.entry(id.name.to_string()).or_default();
                for element in &it.body.body {
                    let ClassElement::PropertyDefinition(property) = element else {
                        continue;
                    };
                    if property.r#static {
                        if let Some(name) = property.key.static_name() {
                            set.insert(name.to_string());
                        }
                    }
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new());
    collect.visit_program(program);
    collect.0
}

#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn class_members(
    program: &Program<'_>,
) -> std::collections::HashMap<String, std::collections::HashSet<String>> {
    struct Collect(
        std::collections::HashMap<String, std::collections::HashSet<String>>,
        std::collections::HashMap<String, Vec<String>>,
    );
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                let set = self.0.entry(id.name.to_string()).or_default();
                for element in &it.body.body {
                    match element {
                        ClassElement::PropertyDefinition(property) => {
                            if let Some(name) = property.key.static_name() {
                                set.insert(name.to_string());
                            }
                        }
                        ClassElement::MethodDefinition(method) => {
                            if let Some(name) = method.key.static_name() {
                                set.insert(name.to_string());
                            }
                        }
                        _ => {}
                    }
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }

        /// An interface's members are judged the same way
        /// (`Property 'notAReal' does not exist on type 'Rect'.`).
        fn visit_ts_interface_declaration(
            &mut self,
            it: &oxc_ast::ast::TSInterfaceDeclaration<'a>,
        ) {
            let set = self.0.entry(it.id.name.to_string()).or_default();
            for element in &it.body.body {
                match element {
                    oxc_ast::ast::TSSignature::TSPropertySignature(property) => {
                        if let PropertyKey::StaticIdentifier(name) = &property.key {
                            set.insert(name.name.to_string());
                        }
                    }
                    oxc_ast::ast::TSSignature::TSMethodSignature(method) => {
                        if let PropertyKey::StaticIdentifier(name) = &method.key {
                            set.insert(name.name.to_string());
                        }
                    }
                    _ => {}
                }
            }
            let mut parents = Vec::new();
            for heritage in &it.extends {
                if let oxc_ast::ast::Expression::Identifier(id) = &heritage.expression {
                    parents.push(id.name.to_string());
                }
            }
            if !parents.is_empty() {
                self.1.insert(it.id.name.to_string(), parents);
            }
            oxc_ast_visit::walk::walk_ts_interface_declaration(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new(), Default::default());
    collect.visit_program(program);
    // `interface Derived extends Base` 的父接口成员也算 `Derived` 的成员
    // （`fixtures/ts-interface-extends-interface` 的参考侧 exit=0）。
    for _ in 0..8 {
        let snapshot = collect.0.clone();
        for (name, list) in &collect.1 {
            for parent in list {
                let Some(inherited) = snapshot.get(parent).cloned() else {
                    continue;
                };
                let entry = collect.0.entry(name.clone()).or_default();
                for member in inherited {
                    entry.insert(member);
                }
            }
        }
    }
    collect.0
}

/// `(structures carrying @Entry, structures carrying @Component)` in this file.
///
/// The component count is what makes the page rules apply at all: a page is a file with ArkUI
/// structures in it, and a plain TypeScript file that merely sits under `pages/` is not one.
/// Structs declared in this file that carry none of the three decorators that make one a
/// component: offset one character before the name, which is where the reference anchors the
/// warning (measured 22:7 of `fixtures/ui-entry-count`, `struct` occupying columns 1–6).
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn undecorated_structs(
    program: &Program<'_>,
    source: &str,
) -> Vec<(usize, String, bool)> {
    struct Collect<'s> {
        source: &'s str,
        found: Vec<(usize, String, bool)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            // A decorator is either a bare name (`@Entry`) or a call
            // (`@Entry({ useSharedStorage: true })`); both count, and the reference accepts the
            // argument form without demanding a bare one (fixtures/probe-use-shared-storage
            // golden has no 10905402).
            let decorated = |name: &str| {
                it.decorators.iter().any(|decorator| {
                    let target = match &decorator.expression {
                        Expression::Identifier(identifier) => Some(identifier.name.as_str()),
                        Expression::CallExpression(call) => match &call.callee {
                            Expression::Identifier(identifier) => Some(identifier.name.as_str()),
                            _ => None,
                        },
                        _ => None,
                    };
                    target == Some(name)
                })
            };
            if let Some(id) = &it.id {
                let is_struct = self.source[..id.span.start as usize]
                    .trim_end()
                    .ends_with("struct");
                let component =
                    decorated("Component") || decorated("ComponentV2") || decorated("CustomDialog");
                if is_struct && !component {
                    // The two shapes the reference distinguishes: a struct that would be a page
                    // (`@Entry` present) draws a warning one character before the name (measured
                    // 22:7 of `fixtures/ui-entry-count`), while one with no component decorator at
                    // all is an error anchored at the `struct` keyword (`10905233`, 1:1 of
                    // `fixtures/ui-struct-decorator`).
                    let start = id.span.start as usize;
                    let keyword = self.source[..start].rfind("struct").unwrap_or(start - 1);
                    let anchor = if decorated("Entry") {
                        start - 1
                    } else {
                        keyword
                    };
                    self.found
                        .push((anchor, id.name.to_string(), decorated("Entry")));
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect {
        source,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn structure_counts(
    program: &Program<'_>,
) -> (usize, usize) {
    struct Collect(usize, usize);
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            // A decorator is either a bare name (`@Entry`) or a call
            // (`@Entry({ useSharedStorage: true })`); both count, and the reference accepts the
            // argument form without demanding a bare one (fixtures/probe-use-shared-storage
            // golden has no 10905402).
            let decorated = |name: &str| {
                it.decorators.iter().any(|decorator| {
                    let target = match &decorator.expression {
                        Expression::Identifier(identifier) => Some(identifier.name.as_str()),
                        Expression::CallExpression(call) => match &call.callee {
                            Expression::Identifier(identifier) => Some(identifier.name.as_str()),
                            _ => None,
                        },
                        _ => None,
                    };
                    target == Some(name)
                })
            };
            if decorated("Entry") {
                self.0 += 1;
            }
            if decorated("Component") {
                self.1 += 1;
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect(0, 0);
    collect.visit_program(program);
    (collect.0, collect.1)
}

/// Classes declared in this file.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn class_names(
    program: &Program<'_>,
) -> std::collections::BTreeSet<String> {
    struct Collect(std::collections::BTreeSet<String>);
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                self.0.insert(id.name.to_string());
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect(std::collections::BTreeSet::new());
    collect.visit_program(program);
    collect.0
}

/// Functions declared in this file without a return type.
/// The `function` declarations whose parent is a `SourceFile` or a `ModuleBlock`: the only two
/// offsets the reference accepts, and the two that make a declaration *not* a local function.
///
/// `handleFunctionDeclaration` (`typescript.js:163688`) is a parent-kind test and nothing else:
///
/// ```js
/// const parent = tsFunctionDeclaration.parent;
/// if (!isSourceFile(parent) && !isModuleBlock(parent)) {
///   this.incrementCounters(tsFunctionDeclaration, 39 /* LocalFunction */);
/// }
/// ```
///
/// Being a syntax fact, it needs no type checker — which is why this rule is decided on the tree
/// and never on the text. A `function` written inside a template literal is *text*, not a
/// `FunctionDeclaration`, so it cannot reach this set or the judge that reads it
/// (`migrate-align/WebReader-flat/entry/pages/Index.ets` 28:5 is HTML inside `ERROR_PAGE_HTML`).
///
/// oxc wraps `export function f() {}` in an `ExportNamedDeclaration`, while TypeScript keeps the
/// declaration a direct statement of the file with an `export` modifier; the wrappers below are
/// looked through for exactly that reason. `namespace N { function f() {} }` is a `ModuleBlock`,
/// so the declaration inside it stays module-scope.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn module_scope_function_declarations(
    program: &Program<'_>,
) -> std::collections::HashSet<usize> {
    fn walk(statements: &[Statement<'_>], out: &mut std::collections::HashSet<usize>) {
        for statement in statements {
            match statement {
                Statement::FunctionDeclaration(function) => {
                    out.insert(function.span.start as usize);
                }
                Statement::ExportNamedDeclaration(export) => {
                    if let Some(oxc_ast::ast::Declaration::FunctionDeclaration(function)) =
                        &export.declaration
                    {
                        out.insert(function.span.start as usize);
                    }
                }
                Statement::ExportDefaultDeclaration(export) => {
                    if let oxc_ast::ast::ExportDefaultDeclarationKind::FunctionDeclaration(
                        function,
                    ) = &export.declaration
                    {
                        out.insert(function.span.start as usize);
                    }
                }
                Statement::TSModuleDeclaration(declaration) => {
                    if let Some(oxc_ast::ast::TSModuleDeclarationBody::TSModuleBlock(block)) =
                        &declaration.body
                    {
                        walk(&block.body, out);
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = std::collections::HashSet::new();
    walk(&program.body, &mut out);
    out
}

#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn unannotated_functions(
    program: &Program<'_>,
) -> std::collections::BTreeSet<String> {
    struct Collect(std::collections::BTreeSet<String>);
    impl<'a> Visit<'a> for Collect {
        fn visit_function(&mut self, it: &Function<'a>, flags: oxc_syntax::scope::ScopeFlags) {
            if it.return_type.is_none() {
                if let Some(id) = &it.id {
                    self.0.insert(id.name.to_string());
                }
            }
            oxc_ast_visit::walk::walk_function(self, it, flags);
        }
    }
    let mut collect = Collect(std::collections::BTreeSet::new());
    collect.visit_program(program);
    collect.0
}

/// Byte offsets of every `this` inside a function.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn this_spans(function: &Function<'_>) -> Vec<usize> {
    struct Collect(Vec<usize>);
    impl<'a> Visit<'a> for Collect {
        fn visit_this_expression(&mut self, it: &ThisExpression) {
            self.0.push(it.span.start as usize);
        }
    }
    let mut collect = Collect(Vec::new());
    if let Some(body) = &function.body {
        for statement in &body.statements {
            collect.visit_statement(statement);
        }
    }
    collect.0
}

/// 本文件里 `const x = new SomeClass();` 的绑定：`x -> SomeClass`。
/// Classes declared with an `extends` clause: their declared members are only part of the surface.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn extended_classes(
    program: &Program<'_>,
) -> std::collections::HashSet<String> {
    struct Collect(std::collections::HashSet<String>);
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &oxc_ast::ast::Class<'a>) {
            if let (Some(id), Some(_)) = (&it.id, &it.super_class) {
                self.0.insert(id.name.to_string());
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashSet::new());
    collect.visit_program(program);
    collect.0
}

#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn instance_bindings(
    program: &Program<'_>,
) -> std::collections::HashMap<String, String> {
    struct Collect(std::collections::HashMap<String, String>);
    impl<'a> Visit<'a> for Collect {
        fn visit_variable_declaration(&mut self, it: &oxc_ast::ast::VariableDeclaration<'a>) {
            for declarator in &it.declarations {
                let oxc_ast::ast::BindingPatternKind::BindingIdentifier(declared) =
                    &declarator.id.kind
                else {
                    continue;
                };
                let Some(init) = &declarator.init else {
                    continue;
                };
                let Expression::NewExpression(new_expression) = init else {
                    // Not an instance construction: whatever an earlier declaration of this name
                    // was, it does not describe this local.
                    self.0.remove(declared.name.as_str());
                    continue;
                };
                let Expression::Identifier(callee) = &new_expression.callee else {
                    continue;
                };
                let oxc_ast::ast::BindingPatternKind::BindingIdentifier(id) = &declarator.id.kind
                else {
                    continue;
                };
                // `const budget: TargetSizeParameters = …` and `const budget:
                // VideoBitrateBudget = …` in one file are two locals sharing a name; judging the
                // second against the first's class reported a field that class does not have.
                let name = id.name.to_string();
                let class = callee.name.to_string();
                match self.0.get(&name) {
                    Some(existing) if *existing != class => {
                        self.0.remove(&name);
                    }
                    _ => {
                        self.0.insert(name, class);
                    }
                }
            }
            oxc_ast_visit::walk::walk_variable_declaration(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new());
    collect.visit_program(program);
    collect.0
}

/// class 成员的声明类型：`Outer -> {inner: Inner}`。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn class_member_types(
    program: &Program<'_>,
) -> std::collections::HashMap<String, std::collections::HashMap<String, String>> {
    struct Collect(std::collections::HashMap<String, std::collections::HashMap<String, String>>);
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                let entry = self.0.entry(id.name.to_string()).or_default();
                for element in &it.body.body {
                    let ClassElement::PropertyDefinition(property) = element else {
                        continue;
                    };
                    let Some(name) = property.key.static_name() else {
                        continue;
                    };
                    let Some(annotation) = &property.type_annotation else {
                        continue;
                    };
                    // 数组类型也收：`private data: string[] = []` 的字段名要能被索引检查
                    // 认出来（`fixtures/lazy-forms` 的 `this.data[index]`）。
                    let spelled = match &annotation.type_annotation {
                        oxc_ast::ast::TSType::TSArrayType(_) => "[]".to_string(),
                        oxc_ast::ast::TSType::TSTypeReference(reference) => {
                            let oxc_ast::ast::TSTypeName::IdentifierReference(type_name) =
                                &reference.type_name
                            else {
                                continue;
                            };
                            type_name.name.to_string()
                        }
                        _ => continue,
                    };
                    entry.insert(name.to_string(), spelled);
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new());
    collect.visit_program(program);
    collect.0
}

/// `Class.member(...)` 的词法形态：（类名起点、点号起点、成员名起点、调用右括号之后）。
///
/// 模板字符串里的 `${ … }` 不在词法流里，单独切开再扫：`Text(`${Counter.bump()}`)`
/// 就是这种形态（`fixtures/arkts-standalone-this-static` 的 14 行）。
pub(in crate::build::stage::ets_checker) fn class_member_calls(
    source: &str,
    class_names: &std::collections::BTreeSet<String>,
) -> Vec<(usize, usize, usize, usize)> {
    let mut out = Vec::new();
    // 只判模板字符串里的调用：参考侧对 `Text(`${Counter.bump()}`)` 报那一组，而对
    // `.fontColor(ProxyData.getColorForLatency(…))` 这种参数位置的静态方法调用一条都不报
    // （`fixtures/arkts-standalone-this-static` 的 14 行 vs `fixtures/proxy-node-item` 的 98 行）。
    for token in crate::build::lex::tokenize(source) {
        if token.kind != crate::build::lex::Kind::Template {
            continue;
        }
        for (start, end) in template_expressions(&token) {
            scan_class_member_calls(&source[start..end], start, class_names, &mut out);
        }
    }
    out
}

/// `source[base..]` 里每一处 `Class.member(...)`；`base` 是它在整份源码里的起点。
fn scan_class_member_calls(
    source: &str,
    base: usize,
    class_names: &std::collections::BTreeSet<String>,
    out: &mut Vec<(usize, usize, usize, usize)>,
) {
    let tokens = crate::build::lex::tokenize(source);
    let mut i = 0usize;
    while i + 3 < tokens.len() {
        let object = &tokens[i];
        let dot = &tokens[i + 1];
        let member = &tokens[i + 2];
        let open = &tokens[i + 3];
        let prior_new = i > 0
            && tokens[i - 1].kind == crate::build::lex::Kind::Ident
            && tokens[i - 1].text == "new";
        if object.kind == crate::build::lex::Kind::Ident
            && member.kind == crate::build::lex::Kind::Ident
            && dot.is_punct('.')
            && open.is_punct('(')
            && !prior_new
            && class_names.contains(object.text)
        {
            let mut depth = 0usize;
            let mut j = i + 3;
            let mut close = open.end;
            while j < tokens.len() {
                if tokens[j].is_punct('(') {
                    depth += 1;
                } else if tokens[j].is_punct(')') {
                    depth -= 1;
                    if depth == 0 {
                        close = tokens[j].end;
                        break;
                    }
                }
                j += 1;
            }
            out.push((
                base + object.start,
                base + dot.start,
                base + member.start,
                base + close,
            ));
            i = j + 1;
            continue;
        }
        i += 1;
    }
}

/// The class each variable of this file is declared with: `input: Holder` in a parameter list or a
/// field. Only names the file also declares as a class are recorded, so an imported type cannot
/// make a reader look one up.
pub(in crate::build::stage::ets_checker) fn variable_class_types(
    source: &str,
    classes: &[String],
) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let bytes = source.as_bytes();
    for (at, byte) in bytes.iter().enumerate() {
        if *byte != b':' {
            continue;
        }
        // The name before the colon.
        let mut start = at;
        while start > 0 {
            let c = source[..start].chars().next_back().unwrap_or(' ');
            if c.is_alphanumeric() || c == '_' || c == '$' {
                start -= c.len_utf8();
            } else {
                break;
            }
        }
        let variable = &source[start..at];
        if variable.is_empty() || variable.starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        // The type after it.
        let rest = source[at + 1..].trim_start();
        let spelled: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if spelled.is_empty() || !classes.iter().any(|class| class == &spelled) {
            continue;
        }
        out.insert(variable.to_string(), spelled);
    }
    out
}

/// Offsets of `<variable>.<member>` where the variable's declared class is `class`.
pub(in crate::build::stage::ets_checker) fn instance_member_offsets(
    source: &str,
    variables: &std::collections::HashMap<String, String>,
    class: &str,
    member: &str,
) -> Vec<usize> {
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(found) = source[from..].find(member) {
        let start = from + found;
        from = start + member.len();
        if start == 0 || source.as_bytes()[start - 1] != b'.' {
            continue;
        }
        let after = source[start + member.len()..].chars().next();
        if after.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$') {
            continue;
        }
        let dot = start - 1;
        let mut at = dot;
        while at > 0 {
            let c = source[..at].chars().next_back().unwrap_or(' ');
            if c.is_alphanumeric() || c == '_' || c == '$' {
                at -= c.len_utf8();
            } else {
                break;
            }
        }
        let receiver = &source[at..dot];
        if receiver.is_empty() || receiver == "this" {
            continue;
        }
        if variables.get(receiver).map(String::as_str) == Some(class) {
            out.push(start);
        }
    }
    out
}
