//! Declaration and type resolution: what a declaration spells out, what type an
//! annotation or an initialiser denotes, how many parameters a signature declares.
//!
//! The type system here is shallow on purpose — `TypeShape` is a shape, not a type — and
//! every answer stays at the level the reference's linter needs.

use super::super::*;

/// 这个类声明的是不是 `struct`（不是普通 `class`）。
///
/// `parser_view` 把 `struct` 等长换成 `class `（见 [`rewritten`]），所以字符串里那六个字节
/// 仍然是 `struct`：名字起点往前看，跳过空白后尾巴是 `struct` 的就是它。
/// （`struct <名字>` 的 `struct` 与名字之间只有空白；`export struct X` 也一样。）
pub(in crate::build::stage::ets_checker) fn declared_as_struct(
    source: &str,
    name_start: usize,
) -> bool {
    source[..name_start].trim_end().ends_with("struct")
}

/// `@BuilderParam` 属性的初始化表达式：`(装饰器锚点, 初始值里被引用的名字)`。
///
/// 参考侧 `judgeBuilderParamAssignedByBuilder`（`process_component_member.js`）只看
/// initializer 是不是 `@Builder` 函数名或 `@LocalBuilder` 方法名：裸标识符取它自己，
/// `this.method` 这类属性访问取最后一段。没有 `=` 的声明不进这里。
pub(in crate::build::stage::ets_checker) fn builder_param_initialisers(
    source: &str,
) -> Vec<(usize, String)> {
    const TAG: &str = "@BuilderParam";
    let mut found = Vec::new();
    let mut from = 0usize;
    while let Some(offset) = source[from..].find(TAG) {
        let at = from + offset;
        from = at + TAG.len();
        let Some(semi) = source[from..].find(';') else {
            break;
        };
        let decl = &source[from..from + semi];
        let Some(eq) = decl.find('=') else {
            continue;
        };
        // 从右往左取第一个非空段：就是初始值里最后被引用的那个名字。
        let name: String = decl[eq + 1..]
            .rsplit(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .find(|part| !part.is_empty())
            .unwrap_or("")
            .to_string();
        if !name.is_empty() {
            found.push((at, name));
        }
    }
    found
}

/// 每个 struct 里声明为某个具名类型（接口/类）的字段：`box: Shape` → `box` → `Shape`。
///
/// 与 [`struct_field_types`] 分开：那张表只收 `number`/`string`/`boolean`，用来判组件实参的
/// 基本类型，加入具名类型会改变那些判定。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn struct_object_field_types(
    program: &Program<'_>,
    source: &str,
) -> std::collections::HashMap<String, std::collections::HashMap<String, String>> {
    struct Collect<'s> {
        source: &'s str,
        found: std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                let is_struct = self.source[..id.span.start as usize]
                    .trim_end()
                    .ends_with("struct");
                if is_struct {
                    let mut fields = std::collections::HashMap::new();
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
                        let TSType::TSTypeReference(reference) = &annotation.type_annotation else {
                            continue;
                        };
                        let TSTypeName::IdentifierReference(base) = &reference.type_name else {
                            continue;
                        };
                        fields.insert(name.to_string(), base.name.to_string());
                    }
                    if !fields.is_empty() {
                        self.found.insert(id.name.to_string(), fields);
                    }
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

/// Identifiers declared as function, method or arrow parameters anywhere in one source text.
///
/// The text-level rules have no scope, so this is the cheapest way to know that a name is a local
/// binding rather than the import it shares a spelling with.
pub(in crate::build::stage::ets_checker) fn parameter_names(
    source: &str,
) -> std::collections::HashSet<String> {
    const KEYWORDS: [&str; 16] = [
        "if", "for", "while", "switch", "catch", "return", "typeof", "new", "delete", "void",
        "await", "in", "of", "else", "do", "case",
    ];
    let mut out = std::collections::HashSet::new();
    let bytes = source.as_bytes();
    for (index, ch) in source.char_indices() {
        if ch != '(' {
            continue;
        }
        let mut depth = 1usize;
        let mut cursor = index + 1;
        let mut end = None;
        while cursor < bytes.len() {
            match bytes[cursor] as char {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(cursor);
                        break;
                    }
                }
                _ => {}
            }
            cursor += 1;
        }
        let Some(end) = end else {
            continue;
        };
        let after = source[end + 1..].trim_start();
        let before = source[..index].trim_end();
        let word: String = before
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let named_declaration = !word.is_empty()
            && !KEYWORDS.contains(&word.as_str())
            && (after.starts_with('{') || after.starts_with(':'));
        let arrow = after.starts_with("=>");
        if !named_declaration && !arrow {
            continue;
        }
        for part in source[index + 1..end].split(',') {
            let part = part.trim();
            let part = part.trim_start_matches("...");
            let name: String = part
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if !name.is_empty() && !KEYWORDS.contains(&name.as_str()) {
                out.insert(name);
            }
        }
    }
    out
}

/// The primitive a type keyword names, when the annotation is one.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn primitive_name(
    ts_type: &TSType<'_>,
) -> Option<&'static str> {
    match ts_type {
        TSType::TSNumberKeyword(_) => Some("number"),
        TSType::TSStringKeyword(_) => Some("string"),
        TSType::TSBooleanKeyword(_) => Some("boolean"),
        _ => None,
    }
}

/// The primitive a literal initialiser carries, when it is one.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn literal_name(
    value: &Expression<'_>,
) -> Option<&'static str> {
    match value {
        Expression::StringLiteral(_) => Some("string"),
        Expression::NumericLiteral(_) => Some("number"),
        Expression::BooleanLiteral(_) => Some("boolean"),
        _ => None,
    }
}

/// Offsets and names of the classes, interfaces and type aliases this file declares.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn declared_type_names(
    program: &Program<'_>,
    _source: &str,
) -> Vec<(usize, String, bool)> {
    struct Collect {
        found: Vec<(usize, String, bool)>,
    }
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                self.found
                    .push((id.span.start as usize, id.name.to_string(), true));
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }

        fn visit_ts_interface_declaration(
            &mut self,
            it: &oxc_ast::ast::TSInterfaceDeclaration<'a>,
        ) {
            self.found
                .push((it.id.span.start as usize, it.id.name.to_string(), false));
            oxc_ast_visit::walk::walk_ts_interface_declaration(self, it);
        }

        fn visit_ts_type_alias_declaration(
            &mut self,
            it: &oxc_ast::ast::TSTypeAliasDeclaration<'a>,
        ) {
            self.found
                .push((it.id.span.start as usize, it.id.name.to_string(), false));
            oxc_ast_visit::walk::walk_ts_type_alias_declaration(self, it);
        }
    }
    let mut collect = Collect { found: Vec::new() };
    collect.visit_program(program);
    collect.found
}

/// 每个 struct 的 `@ObjectLink` 字段名，以及没有状态装饰器的普通字段名。
///
/// 父组件把普通字段绑给子组件的 `@ObjectLink` 时，参考侧报
/// `The 'regular' property 'plain' cannot be assigned to the '@ObjectLink' property 'model'.`
/// （10905315，锚点在传入值，`fixtures/ui-object-link-plain` 的 23:22）。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn struct_link_and_regular_fields(
    program: &Program<'_>,
) -> StructLinkFields {
    struct Collect {
        links: std::collections::HashSet<(String, String, String)>,
        regular: std::collections::HashSet<(String, String)>,
    }
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &oxc_ast::ast::Class<'a>) {
            let name = it.id.as_ref().map(|id| id.name.to_string());
            if let Some(name) = name {
                for element in &it.body.body {
                    let ClassElement::PropertyDefinition(property) = element else {
                        continue;
                    };
                    let Some(field) = property.key.static_name().map(|n| n.to_string()) else {
                        continue;
                    };
                    // `@Link` 与 `@ObjectLink` 都要求来源是状态字段，消息里写的是各自的装饰器名。
                    let link = property.decorators.iter().find_map(|decorator| {
                        let Expression::Identifier(id) = &decorator.expression else {
                            return None;
                        };
                        match id.name.as_str() {
                            "ObjectLink" | "Link" => Some(id.name.to_string()),
                            _ => None,
                        }
                    });
                    if let Some(decorator_name) = link {
                        self.links.insert((name.clone(), field, decorator_name));
                        continue;
                    }
                    let decorated = property.decorators.iter().any(|decorator| {
                        let Expression::Identifier(id) = &decorator.expression else {
                            return false;
                        };
                        matches!(
                            id.name.as_str(),
                            "State"
                                | "Link"
                                | "Prop"
                                | "Provide"
                                | "Consume"
                                | "ObjectLink"
                                | "StorageLink"
                                | "StorageProp"
                                | "Local"
                                | "Param"
                                | "Event"
                                | "Monitor"
                                | "Computed"
                                | "Trace"
                        )
                    });
                    if !decorated {
                        self.regular.insert((name.clone(), field));
                    }
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect {
        links: std::collections::HashSet::new(),
        regular: std::collections::HashSet::new(),
    };
    collect.visit_program(program);
    (collect.links, collect.regular)
}

/// Interfaces of this file that declare an index signature, with the type it answers, and the
/// offset of its `[`: ArkTS has no indexed signatures (`arkts-no-indexed-signatures`, 10605017 at
/// the bracket — 2:3 of `fixtures/type-index-signature`), and a literal declared to be one of them
/// counts as untyped (10605038 at the `{`, 6:18) with each value judged against that type (10505001
/// at the key, 6:20).
pub(in crate::build::stage::ets_checker) fn index_signature_types(
    source: &str,
) -> std::collections::HashMap<String, (usize, String)> {
    let mut found = std::collections::HashMap::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("interface ") {
        let start = from + at;
        let after = &source[start + "interface ".len()..];
        // 字节长度，不是字符数：下面 `after[..name_len]` 与 `start + "xxx ".len() + name_len`
        // 都是字节索引，非 ASCII 的声明名（`struct 中文组件`）用 `chars().count()` 会让切片落在
        // 字符中间 panic。
        let name_len = after
            .char_indices()
            .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$'))
            .map_or(after.len(), |(at, _)| at);
        from = start + "interface ".len() + name_len.max(1);
        if name_len == 0 {
            continue;
        }
        let name = after[..name_len].to_string();
        let tail = &after[name_len..];
        let Some(open) = tail.find('{') else {
            continue;
        };
        let body_at = start + "interface ".len() + name_len + open;
        let Some(body_end) = matching_brace(source, body_at) else {
            continue;
        };
        let body = &source[body_at + 1..body_end];
        // `[key: string]: number;`
        let mut cursor = 0usize;
        let bytes = body.as_bytes();
        while cursor < bytes.len() {
            if bytes[cursor] == b'[' {
                let rest = &body[cursor..];
                if let Some(close) = rest.find(']') {
                    let after_close = &rest[close + 1..];
                    if let Some(colon) = after_close.find(':') {
                        let value = after_close[colon + 1..]
                            .split([';', '\n'])
                            .next()
                            .unwrap_or("")
                            .trim();
                        let spelling = match value {
                            "number" => Some("number"),
                            "string" => Some("string"),
                            "boolean" => Some("boolean"),
                            _ => None,
                        };
                        if let Some(spelling) = spelling {
                            found
                                .insert(name.clone(), (body_at + 1 + cursor, spelling.to_string()));
                            break;
                        }
                    }
                }
            }
            cursor += 1;
        }
    }
    found
}

/// Type aliases of the form `type Names = Record<string, T>`. ArkTS has no mapped types either: a
/// literal declared to be one is untyped (10605038 at the `{`) and each value is judged against `T`
/// (10505001 at the key — measured 4:20 and 4:22 of `fixtures/type-mapped-alias`). Unlike an
/// interface index signature this shape draws no `10605017`.
pub(in crate::build::stage::ets_checker) fn record_alias_types(
    source: &str,
) -> std::collections::HashMap<String, (usize, String)> {
    let mut found = std::collections::HashMap::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("type ") {
        let start = from + at;
        let after = &source[start + "type ".len()..];
        // 字节长度，不是字符数：下面 `after[..name_len]` 与 `start + "xxx ".len() + name_len`
        // 都是字节索引，非 ASCII 的声明名（`struct 中文组件`）用 `chars().count()` 会让切片落在
        // 字符中间 panic。
        let name_len = after
            .char_indices()
            .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$'))
            .map_or(after.len(), |(at, _)| at);
        from = start + "type ".len() + name_len.max(1);
        if name_len == 0 {
            continue;
        }
        let name = after[..name_len].to_string();
        let rest = &after[name_len..];
        let Some(equal) = rest.find('=') else {
            continue;
        };
        let tail = rest[equal + 1..].trim_start();
        let Some(inner) = tail.strip_prefix("Record<") else {
            continue;
        };
        let Some(close) = inner.find(',') else {
            continue;
        };
        let value = inner[close + 1..].split('>').next().unwrap_or("").trim();
        let spelling = match value {
            "number" => Some("number"),
            "string" => Some("string"),
            "boolean" => Some("boolean"),
            _ => None,
        };
        if let Some(spelling) = spelling {
            found.insert(name, (start, spelling.to_string()));
        }
    }
    found
}

/// Declared parameter spellings of every `@Builder` method, keyed by name, for the literal check
/// `this.card(1)` against `@Builder card(title: string)` (measured 13:17 of
/// `fixtures/ui-builder-type`).
pub(in crate::build::stage::ets_checker) fn builder_param_spellings(
    source: &str,
) -> std::collections::HashMap<String, (bool, Vec<String>)> {
    let mut table = std::collections::HashMap::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("@Builder") {
        let start = from + at;
        let after = &source[start + "@Builder".len()..];
        let rest = after.trim_start();
        from = start + "@Builder".len();
        // `@Builder function card(...)` is called bare, `@Builder card(...)` as `this.card(...)`.
        let (rest, bare) = match rest.strip_prefix("function") {
            Some(rest) => (rest.trim_start(), true),
            None => (rest, false),
        };
        let name_len = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .count();
        if name_len == 0 {
            continue;
        }
        let name = rest[..name_len].to_string();
        let tail = &rest[name_len..];
        let Some(params_at) = tail.find('(') else {
            continue;
        };
        let params = &tail[params_at + 1..];
        let Some(close) = params.find(')') else {
            continue;
        };
        let inside = params[..close].trim();
        if inside.is_empty() {
            table.insert(name, (bare, Vec::new()));
            continue;
        }
        let spelled: Vec<String> = split_top_level(inside)
            .iter()
            .map(|parameter| {
                let Some(colon) = parameter.find(':') else {
                    return "_".to_string();
                };
                let type_text = parameter[colon + 1..].trim();
                match type_text {
                    "number" => "number".to_string(),
                    "string" => "string".to_string(),
                    "boolean" => "boolean".to_string(),
                    _ => "_".to_string(),
                }
            })
            .collect();
        table.insert(name, (bare, spelled));
    }
    table
}

/// Declared parameter count of every `@Builder` method in the file, keyed by its name.
pub(in crate::build::stage::ets_checker) fn builder_arities(
    source: &str,
) -> std::collections::HashMap<String, usize> {
    let mut table = std::collections::HashMap::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("@Builder") {
        let start = from + at;
        let after = &source[start + "@Builder".len()..];
        let rest = after.trim_start();
        // `@Builder x(…)` is a method; `@Builder function …` is a global builder, whose calls are
        // not `this.<name>(…)` and are not judged here.
        if rest.starts_with("function") {
            from = start + "@Builder".len();
            continue;
        }
        let name_len = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .count();
        if name_len == 0 {
            from = start + "@Builder".len();
            continue;
        }
        let name = rest[..name_len].to_string();
        let tail = &rest[name_len..];
        if let Some(params_at) = tail.find('(') {
            let params = &tail[params_at + 1..];
            if let Some(close) = params.find(')') {
                let inside = params[..close].trim();
                let count = if inside.is_empty() {
                    0
                } else {
                    argument_offsets(inside).len()
                };
                table.insert(name, count);
            }
        }
        from = start + "@Builder".len();
    }
    table
}

/// 类型注解引用的名字，取最后一段（`Ns.V2Model` → `V2Model`，`V2Model<T>` → `V2Model`）；
/// 不是类型引用（联合、字面量、`any` …）时 `None`。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn reference_type_name(
    annotation: &TSTypeAnnotation<'_>,
) -> Option<String> {
    let TSType::TSTypeReference(reference) = &annotation.type_annotation else {
        return None;
    };
    match &reference.type_name {
        TSTypeName::IdentifierReference(id) => Some(id.name.to_string()),
        TSTypeName::QualifiedName(qualified) => Some(qualified.right.name.to_string()),
    }
}

/// Parameter type names of each function, for the ones that name an interface or class of the file.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn function_parameter_named_types(
    program: &Program<'_>,
    known: &std::collections::HashMap<String, std::collections::HashMap<String, String>>,
) -> std::collections::HashMap<String, Vec<String>> {
    struct Collect<'k> {
        known: &'k std::collections::HashMap<String, std::collections::HashMap<String, String>>,
        found: std::collections::HashMap<String, Vec<String>>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_function(
            &mut self,
            it: &oxc_ast::ast::Function<'a>,
            flags: oxc_syntax::scope::ScopeFlags,
        ) {
            if let Some(id) = &it.id {
                let spelled: Vec<String> = it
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
                            return String::new();
                        };
                        let TSType::TSTypeReference(reference) = annotation else {
                            return String::new();
                        };
                        let oxc_ast::ast::TSTypeName::IdentifierReference(name) =
                            &reference.type_name
                        else {
                            return String::new();
                        };
                        let spelled = name.name.to_string();
                        if self.known.contains_key(&spelled) {
                            spelled
                        } else {
                            String::new()
                        }
                    })
                    .collect();
                if spelled.iter().any(|name| !name.is_empty()) {
                    self.found.insert(id.name.to_string(), spelled);
                }
            }
            oxc_ast_visit::walk::walk_function(self, it, flags);
        }
    }
    let mut collect = Collect {
        known,
        found: std::collections::HashMap::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// How the reference spells an object literal in a missing-member message: `{}` when empty and
/// `{ count: number; }` otherwise, each member typed by its literal.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn object_spelling(
    literal: &oxc_ast::ast::ObjectExpression<'_>,
) -> String {
    if literal.properties.is_empty() {
        return "{}".to_string();
    }
    let mut parts = Vec::new();
    for property in &literal.properties {
        let ObjectPropertyKind::ObjectProperty(property) = property else {
            continue;
        };
        let PropertyKey::StaticIdentifier(key) = &property.key else {
            continue;
        };
        let spelled = match &property.value {
            Expression::StringLiteral(_) => "string",
            Expression::NumericLiteral(_) => "number",
            Expression::BooleanLiteral(_) => "boolean",
            _ => continue,
        };
        parts.push(format!("{}: {};", key.name, spelled));
    }
    format!("{{ {} }}", parts.join(" "))
}

/// Element type of each local declared as a primitive array: `xs -> "number"`.
/// The element type of each local declared as a primitive array: `xs -> "number"`.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn array_element_types(
    program: &Program<'_>,
) -> std::collections::HashMap<String, String> {
    struct Collect(std::collections::HashMap<String, String>);
    impl<'a> Visit<'a> for Collect {
        fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
            if let oxc_ast::ast::BindingPatternKind::BindingIdentifier(name) = &it.id.kind {
                if let Some(annotation) = &it.id.type_annotation {
                    if let TSType::TSArrayType(array) = &annotation.type_annotation {
                        let spelling = match array.element_type {
                            TSType::TSNumberKeyword(_) => "number",
                            TSType::TSStringKeyword(_) => "string",
                            TSType::TSBooleanKeyword(_) => "boolean",
                            _ => "",
                        };
                        if !spelling.is_empty() {
                            self.0.insert(name.name.to_string(), spelling.to_string());
                        }
                    }
                }
            }
            oxc_ast_visit::walk::walk_variable_declarator(self, it);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new());
    collect.visit_program(program);
    collect.0
}

/// Read every declaration once: named types first, so a parameter annotated with a type declared
/// later in the file still resolves.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn declared_shapes(
    program: &Program<'_>,
) -> DeclaredShapes {
    struct TypeNames(DeclaredShapes);
    impl<'a> Visit<'a> for TypeNames {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                self.0.types.insert(id.name.to_string(), TypeShape::Object);
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
        fn visit_ts_interface_declaration(
            &mut self,
            it: &oxc_ast::ast::TSInterfaceDeclaration<'a>,
        ) {
            self.0
                .types
                .insert(it.id.name.to_string(), TypeShape::Object);
            oxc_ast_visit::walk::walk_ts_interface_declaration(self, it);
        }
        fn visit_ts_type_alias_declaration(
            &mut self,
            it: &oxc_ast::ast::TSTypeAliasDeclaration<'a>,
        ) {
            let shape = shape_of_type(&it.type_annotation, &self.0.types);
            self.0.types.insert(it.id.name.to_string(), shape);
            oxc_ast_visit::walk::walk_ts_type_alias_declaration(self, it);
        }
        fn visit_ts_enum_declaration(&mut self, it: &TSEnumDeclaration<'a>) {
            self.0
                .types
                .insert(it.id.name.to_string(), TypeShape::Indexable);
            oxc_ast_visit::walk::walk_ts_enum_declaration(self, it);
        }
        fn visit_import_declaration(&mut self, it: &ImportDeclaration<'a>) {
            // `isLibrarySymbol` comes first in the reference: an index into an imported symbol is
            // never this rule's business. A relative specifier names another module of the same
            // project, though, and that module's type is a project object like any other.
            let shape = if it.source.value.as_str().starts_with('.') {
                TypeShape::Object
            } else {
                TypeShape::Indexable
            };
            let Some(specifiers) = &it.specifiers else {
                return;
            };
            for specifier in specifiers {
                let local = match specifier {
                    oxc_ast::ast::ImportDeclarationSpecifier::ImportSpecifier(named) => {
                        &named.local
                    }
                    oxc_ast::ast::ImportDeclarationSpecifier::ImportDefaultSpecifier(default) => {
                        &default.local
                    }
                    oxc_ast::ast::ImportDeclarationSpecifier::ImportNamespaceSpecifier(
                        namespace,
                    ) => &namespace.local,
                };
                self.0.types.insert(local.name.to_string(), shape);
            }
        }
    }

    struct Values(DeclaredShapes);
    impl<'a> Visit<'a> for Values {
        fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
            if let oxc_ast::ast::BindingPatternKind::BindingIdentifier(name) = &it.id.kind {
                let shape = match &it.id.type_annotation {
                    Some(annotation) => shape_of_type(&annotation.type_annotation, &self.0.types),
                    None => it
                        .init
                        .as_ref()
                        .map_or(TypeShape::Unknown, shape_of_initialiser),
                };
                self.0.values.insert(name.name.to_string(), shape);
            }
            oxc_ast_visit::walk::walk_variable_declarator(self, it);
        }
        fn visit_formal_parameter(&mut self, it: &FormalParameter<'a>) {
            if let oxc_ast::ast::BindingPatternKind::BindingIdentifier(name) = &it.pattern.kind {
                if let Some(annotation) = &it.pattern.type_annotation {
                    let shape = shape_of_type(&annotation.type_annotation, &self.0.types);
                    self.0.values.insert(name.name.to_string(), shape);
                }
            }
            oxc_ast_visit::walk::walk_formal_parameter(self, it);
        }
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                let class = id.name.to_string();
                for element in &it.body.body {
                    let ClassElement::PropertyDefinition(field) = element else {
                        continue;
                    };
                    let (PropertyKey::StaticIdentifier(key), Some(annotation)) =
                        (&field.key, &field.type_annotation)
                    else {
                        continue;
                    };
                    let shape = shape_of_type(&annotation.type_annotation, &self.0.types);
                    self.0
                        .fields
                        .entry(class.clone())
                        .or_default()
                        .insert(key.name.to_string(), shape);
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }

    let mut names = TypeNames(DeclaredShapes::default());
    names.visit_program(program);
    let types = names.0.types;
    let mut values = Values(DeclaredShapes {
        types,
        ..DeclaredShapes::default()
    });
    values.visit_program(program);
    values.0
}

/// The shape a type annotation declares.
#[cfg(any(test, not(feature = "typed-checker")))]
fn shape_of_type(
    ty: &TSType<'_>,
    types: &std::collections::HashMap<String, TypeShape>,
) -> TypeShape {
    match ty {
        TSType::TSArrayType(_) | TSType::TSTupleType(_) => TypeShape::Sequence,
        TSType::TSStringKeyword(_)
        | TSType::TSAnyKeyword(_)
        | TSType::TSUnknownKeyword(_)
        | TSType::TSNeverKeyword(_) => TypeShape::Indexable,
        TSType::TSTypeReference(reference) => shape_of_type_reference(reference, types),
        TSType::TSParenthesizedType(parenthesized) => {
            shape_of_type(&parenthesized.type_annotation, types)
        }
        // An object type written inline is the "fields" case, and an intersection of them is
        // still one: the reference whitelists neither.
        TSType::TSTypeLiteral(_) | TSType::TSIntersectionType(_) => TypeShape::Object,
        // `isElementAcessAllowed` recurses into a union and answers false on the first member it
        // cannot whitelist, so a union is legal only when every member is.
        TSType::TSUnionType(union) => {
            let shapes: Vec<TypeShape> = union
                .types
                .iter()
                .map(|member| shape_of_type(member, types))
                .collect();
            if shapes.contains(&TypeShape::Object) {
                TypeShape::Object
            } else if shapes
                .iter()
                .all(|shape| matches!(shape, TypeShape::Sequence | TypeShape::Indexable))
            {
                TypeShape::Indexable
            } else {
                TypeShape::Unknown
            }
        }
        _ => TypeShape::Unknown,
    }
}

/// The shape a named type declares: the whitelist spellings by name, then this file's own types.
#[cfg(any(test, not(feature = "typed-checker")))]
fn shape_of_type_reference(
    reference: &TSTypeReference<'_>,
    types: &std::collections::HashMap<String, TypeShape>,
) -> TypeShape {
    let TSTypeName::IdentifierReference(name) = &reference.type_name else {
        // `webview.WebviewController`: a qualified name is a library type.
        return TypeShape::Indexable;
    };
    let bare = name.name.as_str();
    match bare {
        "Array" | "ReadonlyArray" | "ArrayLike" | "ConcatArray" | "Tuple" => TypeShape::Sequence,
        "Record" | "ReadonlyRecord" | "Map" | "ReadonlyMap" | "String" | "esObject" => {
            TypeShape::Indexable
        }
        _ if crate::build::stage::arkts_linter::TYPED_ARRAY_NAMES.contains(&bare) => {
            TypeShape::Sequence
        }
        // A name this file does not declare is a built-in (`Date`, `Object`, `JSON`) or a global
        // from a `.d.ts`: `isLibraryType` / `isIntrinsicObjectType` whitelist both.
        _ => types.get(bare).copied().unwrap_or(TypeShape::Indexable),
    }
}

/// The shape an initialiser declares, for a declaration that carries no annotation.
#[cfg(any(test, not(feature = "typed-checker")))]
fn shape_of_initialiser(init: &Expression<'_>) -> TypeShape {
    match init {
        Expression::ArrayExpression(_) => TypeShape::Sequence,
        Expression::ObjectExpression(_) => TypeShape::Object,
        Expression::StringLiteral(_) | Expression::TemplateLiteral(_) => TypeShape::Indexable,
        _ => TypeShape::Unknown,
    }
}

/// Field types of each struct in this file whose members spell a primitive:
/// `ChildCard -> {label: "string"}`.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn struct_field_types(
    program: &Program<'_>,
    source: &str,
) -> std::collections::HashMap<String, std::collections::HashMap<String, String>> {
    struct Collect<'s> {
        source: &'s str,
        found: std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                let is_struct = self.source[..id.span.start as usize]
                    .trim_end()
                    .ends_with("struct");
                if is_struct {
                    let mut fields = std::collections::HashMap::new();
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
                        let spelling = match &annotation.type_annotation {
                            TSType::TSNumberKeyword(_) => "number",
                            TSType::TSStringKeyword(_) => "string",
                            TSType::TSBooleanKeyword(_) => "boolean",
                            _ => continue,
                        };
                        fields.insert(name.to_string(), spelling.to_string());
                    }
                    if !fields.is_empty() {
                        self.found.insert(id.name.to_string(), fields);
                    }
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

/// Declared parameter types of each function of this file that spells them with a primitive:
/// `takesNumber` → `["number"]`. A parameter left unannotated contributes `"_"`.
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn function_parameter_types(
    program: &Program<'_>,
) -> std::collections::HashMap<String, Vec<String>> {
    struct Collect(std::collections::HashMap<String, Vec<String>>);
    impl<'a> Visit<'a> for Collect {
        fn visit_function(
            &mut self,
            it: &oxc_ast::ast::Function<'a>,
            flags: oxc_syntax::scope::ScopeFlags,
        ) {
            if let Some(id) = &it.id {
                // A parameter typed by the function's own type parameter takes the spelling of
                // that parameter's constraint: `f<T extends number>(value: T)` called with a string
                // is refused as `… parameter of type 'number'.` (measured 6:22 of
                // `fixtures/type-generic-constraint`).
                let mut constrained: std::collections::HashMap<String, String> =
                    std::collections::HashMap::new();
                if let Some(params) = &it.type_parameters {
                    for parameter in &params.params {
                        let Some(constraint) = &parameter.constraint else {
                            continue;
                        };
                        let spelling = match constraint {
                            TSType::TSNumberKeyword(_) => "number",
                            TSType::TSStringKeyword(_) => "string",
                            TSType::TSBooleanKeyword(_) => "boolean",
                            _ => continue,
                        };
                        constrained.insert(parameter.name.to_string(), spelling.to_string());
                    }
                }
                let spelled: Vec<String> = it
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
                            TSType::TSTypeReference(reference) => match &reference.type_name {
                                oxc_ast::ast::TSTypeName::IdentifierReference(name) => constrained
                                    .get(name.name.as_str())
                                    .cloned()
                                    .unwrap_or_else(|| "_".to_string()),
                                _ => "_".to_string(),
                            },
                            _ => "_".to_string(),
                        }
                    })
                    .collect();
                if spelled.iter().any(|spelling| spelling != "_") {
                    self.0.insert(id.name.to_string(), spelled);
                }
            }
            oxc_ast_visit::walk::walk_function(self, it, flags);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new());
    collect.visit_program(program);
    collect.0
}

/// `name -> (minimum, maximum)` arguments for the functions this file declares.
///
/// The type system reports a call of such a function with too many arguments
/// (`Expected 1 arguments, but got 2.`, 8:22 of `fixtures/type-call-arity`).
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn declared_arity(
    program: &Program<'_>,
) -> std::collections::HashMap<String, (usize, usize)> {
    struct Collect(std::collections::HashMap<String, (usize, usize)>);
    impl<'a> Visit<'a> for Collect {
        fn visit_function(&mut self, it: &Function<'a>, flags: oxc_syntax::scope::ScopeFlags) {
            if let Some(id) = &it.id {
                let mut minimum = 0usize;
                let mut maximum = 0usize;
                for parameter in &it.params.items {
                    // `x = 1` is an assignment pattern and `x?` carries `optional`; both make the
                    // parameter unrequired.
                    let optional = parameter.pattern.optional
                        || matches!(
                            parameter.pattern.kind,
                            oxc_ast::ast::BindingPatternKind::AssignmentPattern(_)
                        );
                    if !optional {
                        minimum += 1;
                    }
                    maximum += 1;
                }
                if it.params.rest.is_some() {
                    maximum = usize::MAX;
                }
                self.0.insert(id.name.to_string(), (minimum, maximum));
            }
            oxc_ast_visit::walk::walk_function(self, it, flags);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new());
    collect.visit_program(program);
    collect.0
}

/// Whether a body returns a `this`, a call to a function whose return type is itself inferred, or a
/// parameter that has no type of its own (and is therefore `any`).
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn returns_limited_type(
    body: &FunctionBody<'_>,
    unannotated: &std::collections::BTreeSet<String>,
    any_params: &std::collections::HashSet<String>,
    arrays: &std::collections::HashMap<String, String>,
    any_locals: &std::collections::HashSet<String>,
) -> bool {
    body.statements.iter().any(|statement| {
        let Statement::ReturnStatement(ret) = statement else {
            return false;
        };
        let Some(argument) = &ret.argument else {
            return false;
        };
        match argument {
            Expression::ThisExpression(_) => true,
            Expression::CallExpression(call) => match &call.callee {
                Expression::Identifier(id) => unannotated.contains(id.name.as_str()),
                // Returning `f.apply(…)`, `f.call(…)` or `f.bind(…)` also leaves the return type
                // to be inferred through a library signature (measured 9:10 of
                // `fixtures/type-return-member-call`).
                Expression::StaticMemberExpression(member) => {
                    matches!(member.property.name.as_str(), "apply" | "call" | "bind")
                }
                _ => false,
            },
            // `return param;` where the parameter carries no type: the return type would have to
            // come from an `any` (measured 1:10 of `fixtures/type-implicit-any`).
            Expression::Identifier(id) => {
                any_params.contains(id.name.as_str()) || any_locals.contains(id.name.as_str())
            }
            // `return import('…')`：动态导入的结果要由库的签名回答，返回类型同样推不出来
            // （`fixtures/arkts-in-and-dynamic-import` 的 17:10）。
            Expression::ImportExpression(_) => true,
            // `return x + y;` where either side is an `any` local (1:10 of
            // `fixtures/arkts-any-unknown`).
            Expression::BinaryExpression(binary) => {
                [&binary.left, &binary.right].iter().any(|side| match side {
                    // `return a + b;` 里未注解的参数同样是 `any`：
                    // `fixtures/arkts-implicit-any-params` 的 1:10。
                    Expression::Identifier(id) => {
                        any_locals.contains(id.name.as_str())
                            || any_params.contains(id.name.as_str())
                    }
                    _ => false,
                })
            }
            // `return xs.notAReal;` — a member read the array does not have, so the return type
            // cannot be inferred (`fixtures/type-array`: 1:10). A member the array *does* have
            // (`return xs.length`) is fine, which the fixtures that returned one measure.
            Expression::StaticMemberExpression(member) => match &member.object {
                Expression::Identifier(object) => {
                    arrays.contains_key(object.name.as_str())
                        && !ARRAY_MEMBERS.contains(&member.property.name.as_str())
                }
                _ => false,
            },
            _ => false,
        }
    })
}

/// 本文件函数的返回类型注解：`compute -> number`。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn function_return_types(
    program: &Program<'_>,
) -> std::collections::HashMap<String, String> {
    struct Collect(std::collections::HashMap<String, String>);
    impl<'a> Visit<'a> for Collect {
        fn visit_function(
            &mut self,
            it: &oxc_ast::ast::Function<'a>,
            flags: oxc_syntax::scope::ScopeFlags,
        ) {
            if let (Some(id), Some(annotation)) = (&it.id, &it.return_type) {
                if let Some(name) = primitive_name(&annotation.type_annotation) {
                    self.0.insert(id.name.to_string(), name.to_string());
                }
            }
            oxc_ast_visit::walk::walk_function(self, it, flags);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new());
    collect.visit_program(program);
    collect.0
}

/// 泛型函数的形参个数：`pair<Left, Right>` → 2。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn generic_function_arity(
    program: &Program<'_>,
) -> std::collections::HashMap<String, usize> {
    struct Collect(std::collections::HashMap<String, usize>);
    impl<'a> Visit<'a> for Collect {
        fn visit_function(
            &mut self,
            it: &oxc_ast::ast::Function<'a>,
            flags: oxc_syntax::scope::ScopeFlags,
        ) {
            if let (Some(id), Some(parameters)) = (&it.id, &it.type_parameters) {
                if !parameters.params.is_empty() {
                    self.0.insert(id.name.to_string(), parameters.params.len());
                }
            }
            oxc_ast_visit::walk::walk_function(self, it, flags);
        }
    }
    let mut collect = Collect(std::collections::HashMap::new());
    collect.visit_program(program);
    collect.0
}
