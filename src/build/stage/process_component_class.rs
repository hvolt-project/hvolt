// process stage: `process_component_class.js` — the class a `struct` becomes.
//
// The reference's `processComponentClass(structNode, errors, checker, …)`
// (`process_component_class.js:48`) returns `createClassDeclaration(modifiers, name,
// typeParameters, updateHeritageClauses(node, errors), members)`: the heritage cla


use crate::build::stage::utils::{ComponentInfo, Protocol};

/// What one source file says that every class of it needs, read once from its tokens.
///
/// Two facts share the pass because both are file-level and both are read while the file is
/// emitted:
///
/// * `@LocalBuilder` — `validate_ui_syntax.js` `setLocalBuilderInFile` sets
///   `storedFileInfo.hasLocalBuilderInFile` the moment a decorator named `LocalBuilder` is seen,
///   and that one flag then drives four emissions: the file header (`process_ui_syntax.js`
///   `processUISyntax` unshifts `checkContextStack()`), the `initialRender` body
///   (`process_component_build.js` `processComponentBuild`), `rerender()`
///   (`process_component_class.js` `addRerenderFunc`) and the method itself
///   (`process_component_class.js` `processComponentMethod` → `localBuilderNode`). The flag is
///   per file, so every class of the file is bracketed, while the names are kept so a `@Builder`
///   method of the same struct keeps its `parent = null` form.
/// * `enum` declarations — the reference's `simpleTypes` counts an enum as a simple type
///   (`process_component_member.js`), so a member declared with one is not a state object and a
///   read of it is never wrapped in `ObservedObject.GetRawObject`.
///
/// The enum set is the file's own declarations only. The reference resolves the name against the
/// whole program (`validate_ui_syntax.js` `enumCollection`), so an enum imported from another
/// file is not known here and its members are read as objects; that overlap is the one place this
/// rule stays wider than the reference.
pub(crate) struct FileFacts {
    /// The file declares at least one `@LocalBuilder` method.
    pub(crate) present: bool,
    /// The method names declared that way.
    pub(crate) names: std::collections::BTreeSet<String>,
    /// The `enum` names the file declares.
    pub(crate) enums: std::collections::BTreeSet<String>,
    /// The `class` names the file declares.
    ///
    /// `isRegularAttrNode` (`process_component_build.js`) reads an `X.Y` value as regular only
    /// when `X` names an enum; a class's static member, a namespace export and a module variable
    /// are all values it reads as dynamic. The reference settles that with the type checker
    /// (`getTypeAtLocation(...).flags & 1056`), hvolt with this declaration table.
    pub(crate) classes: std::collections::BTreeSet<String>,
    /// The `namespace` names the file declares (same use as `classes`).
    pub(crate) namespaces: std::collections::BTreeSet<String>,
    /// The names the file declares with a module-level `const` / `let` / `var` (same use).
    pub(crate) vars: std::collections::BTreeSet<String>,
    /// The file's `type X = …` aliases, `name → body as written`.
    ///
    /// A field whose declared type is an alias is judged by what the alias resolves to, not by
    /// the alias name: the reference asks the checker, which gives a type alias no type of its
    /// own. Measured in `fixtures/observed-property-kind`: `type L = 'a' | 'b'` → simple,
    /// `type B = boolean` → simple (the checker's `boolean` is the `true | false` union),
    /// `type E = LocalKind` → simple, `type N = number` / `type S = string` → **object**
    /// (a stand-alone primitive reached through an alias carries no union).
    pub(crate) aliases: std::collections::BTreeMap<String, String>,
    /// The file declares at least one `@ReusableV2` struct.
    ///
    /// `processStructComponentV2` sets `hasReusableV2` on the file's stored info when it meets
    /// such a struct, and `process_ui_syntax.js` unshifts the reflect helper once per file from
    /// that one flag — so a file with two of them still gets a single declaration.
    pub(crate) has_reusable_v2: bool,
    /// The object-typed member names in scope at each struct, keyed by the struct's declaration
    /// offset.
    ///
    /// `stateObjectCollection` (`process_component_member.js`) is a Set of member **names** that
    /// is filled as structs are processed and never cleared: `isNeedGetRawObject` asks whether
    /// the name is in it, not whether the reading struct declares the member that way. hvolt
    /// lowers one file at a time, so the table is this file's structs accumulated in declaration
    /// order — the closest deterministic reading of a compilation-wide, order-dependent Set
    /// (measured: clashbox `entry/components/Common/Common.ets`, where `Nothing`'s
    /// `@State name: Resource` makes `skipRowList`'s `@State name: string` read wrap).
    pub(crate) object_members:
        std::collections::BTreeMap<usize, std::collections::BTreeSet<String>>,
}







/// Whether a declared type is one the reference's `getDeclarationType`
/// (`process_component_member.js`) calls simple.
///
/// The two shapes are judged by different rules. A single type node is simple when it is the
/// `string`/`number`/`boolean` keyword (`simpleTypes`) or a name `enumCollection` holds; the
/// reference then asks the checker, whose only remaining positive is the `EnumLike` flag, so a
/// bare literal type (`'a'`) is not simple. A union is simple when, after `findNonNullType`
/// drops `undefined`/`null`, one survivor is left (judged as a stand-alone node, so `E |
/// undefined` with `E` an enum is simple and `number | undefined` is not) or every survivor is
/// a primitive (`string | number` is simple). The enum half is the file's own declarations
/// only: the reference resolves the name against the whole program, so an enum imported from
/// another file is still read as an object here.
pub(crate) fn is_simple_type_text(text: Option<&str>, facts: &FileFacts) -> bool {
    let Some(text) = text else {
        return false;
    };
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    let parts: Vec<&str> = text
        .split('|')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() < 2 {
        // One type node: `simpleTypes` holds `string`, `number`, `boolean` and an enum
        // declaration. A literal type (`'a'`) is not one of them, and the checker path that
        // follows rejects it as well (its type carries no `EnumLike` flag), so it lowers to the
        // object property. A declared alias is read through its body, see [`alias_is_simple`].
        return matches!(text, "string" | "number" | "boolean") || decl_is_simple(text, facts, 0);
    }
    // A union: `findNonNullType` drops `undefined`/`null` first, and one survivor is then read
    // as a stand-alone type node would be.
    let kept: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|part| !matches!(*part, "undefined" | "null"))
        .collect();
    if kept.len() == 1 {
        // One survivor is judged as a stand-alone node, and the only stand-alone node that
        // resolves to a union is `boolean` (`true | false`): `boolean | undefined` is simple,
        // `string | undefined` and `number | undefined` are objects (measured 2026-11-07,
        // `fixtures/observed-property-kind` and `ProxyArrangement.ts`).
        return kept[0] == "boolean" || decl_is_simple(kept[0], facts, 0);
    }
    kept.iter().all(|part| is_basic_type_text(part, facts, 0))
}

/// The name and body of the `type X = …` whose `type` keyword sits at `index`.
///
/// The body runs to the end of the line or a `;`, whichever comes first: a declaration is never
/// continued on the next line without a `|` continuation, and the aliases in play are one-liners.
fn alias_declaration(
    tokens: &[crate::build::lex::Token],
    index: usize,
    source: &str,
) -> Option<(String, String)> {
    let name = tokens
        .get(index + 1)
        .filter(|next| next.kind == crate::build::lex::Kind::Ident)?;
    let equals = tokens.get(index + 2).filter(|next| next.is_punct('='))?;
    let mut breadth = 0usize;
    let mut end = equals.end;
    for next in tokens.iter().skip(index + 3) {
        if next.is_punct('(') || next.is_punct('[') || next.is_punct('{') || next.is_punct('<') {
            breadth += 1;
        } else if next.is_punct(')')
            || next.is_punct(']')
            || next.is_punct('}')
            || next.is_punct('>')
        {
            breadth = breadth.saturating_sub(1);
        }
        if breadth == 0 && (next.is_punct(';') || source[equals.end..next.start].contains('\n')) {
            break;
        }
        end = next.end;
    }
    let body = source[equals.end..end].trim();
    if body.is_empty() {
        return None;
    }
    Some((name.text.to_string(), body.to_string()))
}

/// What a type name denotes, as far as the backstore choice is concerned.
///
/// The distinction is the same one the checker makes for the reference: an enum's type is a
/// union of enum literals, a class or interface is an object, and an alias resolves to whatever
/// its body is.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum TypeDecl {
    /// `enum X` / `const enum X`: the checker's type is the union of its members.
    Enum,
    /// `class X` / `namespace X`: an object type.
    Class,
    /// `interface X`: an object type.
    Interface,
    /// `type X = body`, with the body kept as written.
    Alias(String),
}

thread_local! {
    /// The type names every file of the project can see, gathered before any file is lowered
    /// (`fixtures/observed-property-kind-import`). A file cannot answer this alone: the
    /// declaration sits in another module. Kept apart from the `const enum` table — that one
    /// answers "what value does `A.B` render as", this one answers "what kind of type is `X`",
    /// and the two collections only share the pre-scan pass.
    static PROJECT_TYPES: std::cell::RefCell<Vec<(String, TypeDecl)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Publish the project's exported type declarations for the files lowered after this call.
pub(crate) fn set_project_types(entries: &[(String, TypeDecl)]) {
    PROJECT_TYPES.with(|cell| {
        let mut table = cell.borrow_mut();
        table.clear();
        table.extend_from_slice(entries);
    });
}

fn project_type(name: &str) -> Option<TypeDecl> {
    PROJECT_TYPES.with(|cell| {
        cell.borrow()
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, decl)| decl.clone())
    })
}

/// Every type name the given sources export, with what it denotes.
///
/// Only `export`ed declarations are recorded: a name another module cannot import is not a name
/// a field of that module can be declared with. A name declared twice with different
/// declarations is dropped, the same choice `collect_const_enums` makes — at a use site there is
/// no way to tell which declaration is meant, and a wrong kind is worse than none.
pub(crate) fn collect_type_declarations(sources: &[String]) -> Vec<(String, TypeDecl)> {
    let mut table: Vec<(String, TypeDecl)> = Vec::new();
    let mut ambiguous: Vec<String> = Vec::new();
    for source in sources {
        for (name, decl) in types_in(source, false) {
            if ambiguous.contains(&name) {
                continue;
            }
            match table.iter().position(|(known, _)| *known == name) {
                Some(index) if table[index].1 == decl => {}
                Some(index) => {
                    table.remove(index);
                    ambiguous.push(name);
                }
                None => table.push((name, decl)),
            }
        }
    }
    table
}

/// The enum names the SDK's `*.d.ts` files declare (`declare enum FontWeight`).
///
/// The SDK is not part of the project's sources, but a field may name one of its enums
/// (`@State fontWeight: FontWeight` in `ConfigInfo.ets`), and the reference's checker resolves
/// it. Only enums are kept: every SDK interface and class is an object, which is the answer the
/// table already gives by not finding the name.
pub(crate) fn collect_sdk_enums(sources: &[String]) -> Vec<(String, TypeDecl)> {
    let mut names: Vec<(String, TypeDecl)> = Vec::new();
    for source in sources {
        for (name, decl) in types_in(source, true) {
            if decl == TypeDecl::Enum && !names.iter().any(|(known, _)| *known == name) {
                names.push((name, decl));
            }
        }
    }
    names
}

/// The `export`ed (or, for an ambient `*.d.ts`, `declare`d) type declarations of one source.
fn types_in(source: &str, ambient: bool) -> Vec<(String, TypeDecl)> {
    let tokens = crate::build::lex::tokenize(source);
    let mut out = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != crate::build::lex::Kind::Ident {
            continue;
        }
        if !matches!(token.text, "enum" | "class" | "interface" | "type") {
            continue;
        }
        // `export enum` / `export default class`: an `export` sits one or two identifiers
        // back. `export const enum` puts `const` in between, so two is the window.
        let exported = tokens[..index].iter().rev().take(2).any(|previous| {
            previous.kind == crate::build::lex::Kind::Ident
                && (previous.text == "export" || (ambient && previous.text == "declare"))
        });
        if !exported {
            continue;
        }
        let decl = match token.text {
            "enum" => TypeDecl::Enum,
            "class" => TypeDecl::Class,
            "interface" => TypeDecl::Interface,
            _ => {
                if let Some((name, body)) = alias_declaration(&tokens, index, source) {
                    out.push((name, TypeDecl::Alias(body)));
                }
                continue;
            }
        };
        let Some(name) = tokens
            .get(index + 1)
            .filter(|next| next.kind == crate::build::lex::Kind::Ident)
        else {
            continue;
        };
        out.push((name.text.to_string(), decl));
    }
    out
}

/// What a type name denotes, the file's own declarations first.
///
/// A file that declares the name decides: its `enum`, `type` or `class` is the one the field in
/// that file means, and the project table only answers for names the file does not declare.
fn declared_type(name: &str, facts: &FileFacts) -> Option<TypeDecl> {
    if facts.enums.contains(name) {
        return Some(TypeDecl::Enum);
    }
    if let Some(body) = facts.aliases.get(name) {
        return Some(TypeDecl::Alias(body.clone()));
    }
    if facts.classes.contains(name) || facts.namespaces.contains(name) {
        return Some(TypeDecl::Class);
    }
    project_type(name)
}

/// Whether a type name resolves to something the reference calls simple.
fn decl_is_simple(name: &str, facts: &FileFacts, depth: usize) -> bool {
    match declared_type(name, facts) {
        Some(TypeDecl::Enum) => true,
        Some(TypeDecl::Alias(body)) if depth < 2 => alias_body_is_simple(&body, facts, depth + 1),
        _ => false,
    }
}

/// Whether an alias body resolves to a simple type.
///
/// The body must be `boolean` (the checker's `true | false` union), a union, or an enum name.
/// A body that is a stand-alone `number` or `string` is **not** simple: a primitive reached
/// through an alias carries no union, which is the asymmetry `fixtures/observed-property-kind`
/// measures (`numberAlias` object, `boolAlias` simple).
fn alias_body_is_simple(body: &str, facts: &FileFacts, depth: usize) -> bool {
    let body = body.trim();
    if body == "boolean" {
        return true;
    }
    let members: Vec<&str> = body.split('|').map(str::trim).collect();
    if members.len() >= 2 {
        let kept: Vec<&str> = members
            .iter()
            .copied()
            .filter(|part| !matches!(*part, "undefined" | "null"))
            .collect();
        if kept.len() == 1 {
            return kept[0] == "boolean" || decl_is_simple(kept[0], facts, depth);
        }
        return kept
            .iter()
            .all(|part| is_basic_type_text(part, facts, depth));
    }
    matches!(declared_type(body, facts), Some(TypeDecl::Enum))
}

/// One union member the reference's `isBasicType` accepts: a primitive, an enum, or a literal
/// (`TypeFlags` 4092 — the string/number/boolean/bigint/symbol/enum families).
///
/// The reference reaches this predicate only from the union path of `getDeclarationType`; a
/// stand-alone literal type is judged by [`is_simple_type_text`]'s single-part branch instead.
fn is_basic_type_text(part: &str, facts: &FileFacts, depth: usize) -> bool {
    crate::build::ets_compile::is_simple_type(Some(part))
        || matches!(part, "bigint" | "symbol")
        || decl_is_simple(part, facts, depth)
}


/// Read the file's `@LocalBuilder` declarations from its tokens.
///
/// The scan is token-level because the same characters inside a comment or a string are not a
/// declaration, and the lexer already separates those (the reference reads the decorator node,
/// `process_component_class.js` `isBuilderOrLocalBuilder`, never the text).
pub(crate) fn file_facts(source: &str) -> FileFacts {
    let mut present = false;
    let mut names = std::collections::BTreeSet::new();
    let mut enums = std::collections::BTreeSet::new();
    let mut classes = std::collections::BTreeSet::new();
    let mut namespaces = std::collections::BTreeSet::new();
    let mut vars = std::collections::BTreeSet::new();
    let mut aliases = std::collections::BTreeMap::new();
    let tokens = crate::build::lex::tokenize(source);
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != crate::build::lex::Kind::Ident || token.text != "type" {
            continue;
        }
        if let Some((name, body)) = alias_declaration(&tokens, index, source) {
            aliases.insert(name, body);
        }
    }
    // `class` / `namespace` / `const|let|var` declarations: the name is the next identifier.
    // `const enum X` names an enum, which the loop below already records, so the keyword is
    // skipped rather than taken for a declarator.
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != crate::build::lex::Kind::Ident {
            continue;
        }
        let set = match token.text {
            "class" => &mut classes,
            "namespace" => &mut namespaces,
            "const" | "let" | "var" => &mut vars,
            _ => continue,
        };
        let Some(name) = tokens.get(index + 1) else {
            continue;
        };
        if name.kind == crate::build::lex::Kind::Ident
            && !matches!(name.text, "enum" | "namespace" | "class" | "function")
        {
            set.insert(name.text.to_string());
        }
    }
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != crate::build::lex::Kind::Ident || token.text != "enum" {
            continue;
        }
        if let Some(name) = tokens.get(index + 1) {
            if name.kind == crate::build::lex::Kind::Ident {
                enums.insert(name.text.to_string());
            }
        }
    }
    for (index, token) in tokens.iter().enumerate() {
        if !token.is_punct('@') {
            continue;
        }
        let Some(decorator) = tokens.get(index + 1) else {
            continue;
        };
        if decorator.kind != crate::build::lex::Kind::Ident || decorator.text != "LocalBuilder" {
            continue;
        }
        present = true;
        // The declaration's name follows the decorator, past any modifier.
        for next in tokens.iter().skip(index + 2) {
            if next.kind != crate::build::lex::Kind::Ident {
                break;
            }
            if matches!(
                next.text,
                "private" | "public" | "protected" | "static" | "async"
            ) {
                continue;
            }
            names.insert(next.text.to_string());
            break;
        }
    }
    // `@ReusableV2` names a struct, so the decorator run that follows it ends at `struct`.
    let mut has_reusable_v2 = false;
    for (index, token) in tokens.iter().enumerate() {
        if !token.is_punct('@') {
            continue;
        }
        let Some(decorator) = tokens.get(index + 1) else {
            continue;
        };
        if decorator.kind != crate::build::lex::Kind::Ident || decorator.text != "ReusableV2" {
            continue;
        }
        // Walk the rest of the decorator run: another decorator (`@ComponentV2`) is skipped, a
        // `struct` settles it, and anything else (a `class`, a `{`, a `;`) means the decorator
        // is not on a struct at all.
        let mut next = index + 2;
        while let Some(token) = tokens.get(next) {
            if token.is_punct('@') {
                next += 2;
                continue;
            }
            if token.kind == crate::build::lex::Kind::Ident && token.text == "struct" {
                has_reusable_v2 = true;
                break;
            }
            if token.is_punct('(') || token.is_punct('{') || token.is_punct(';') {
                break;
            }
            next += 1;
        }
        if has_reusable_v2 {
            break;
        }
    }
    FileFacts {
        present,
        names,
        enums,
        classes,
        namespaces,
        vars,
        aliases,
        has_reusable_v2,
        // Filled by the caller that owns the parsed structs (`expand_component_file_with`),
        // the only place that sees every struct of the file at once.
        object_members: std::collections::BTreeMap::new(),
    }
}





/// `@Component({ freezeWhenInactive: … })` on the struct named `name`: the initializer the
/// reference passes to `super["initAllowComponentFreeze"](…)`.
///
/// The reference settles this per struct, not per file: `processMembers`
/// (`process_component_class.js`) passes the struct's **own** decorator nodes to
/// `decoratorAssignParams`, and `isFreezeComponents` only accepts a property assignment named
/// `freezeWhenInactive` inside them. A file-wide `contains` on the source therefore put the guard
/// on the plain parent that shares the file with a frozen child (measured on
/// `/tmp/t-probe-freeze-opt`: both `ProbeFreezeInactive` and `Child` carried it).
///
/// The value is the property's own initializer, because the reference drops the same node into
/// the call (`super["initAllowComponentFreeze"](e.componentFreezeParam)`) — `freezeWhenInactive:
/// flag` is emitted as written, and `false` is passed through as `false`.
///
/// The decorator run is read from the token stream (the route `declaration_attributes` takes), so
/// a `@Component` written ahead of `export` is seen too. Only the option object's own properties
/// are read: a `freezeWhenInactive` nested deeper in the argument is not an option of the
/// decorator, and `@Component(options)` naming a variable has no property to pass.
pub(crate) fn freeze_when_inactive_option(source: &str, name: &str) -> Option<String> {
    let tokens: Vec<crate::build::lex::Token<'_>> = crate::build::lex::tokenize(source)
        .into_iter()
        .filter(|token| token.kind != crate::build::lex::Kind::Comment)
        .collect();
    // This struct's declaration. The prepared source spells a struct as a class (`struct` is
    // rewritten before the parser sees it), and a file cannot declare the same name twice, so
    // the first `struct`/`class` followed by the name is this component's own.
    let declaration = tokens.windows(2).position(|pair| {
        pair[0].kind == crate::build::lex::Kind::Ident
            && (pair[0].text == "struct" || pair[0].text == "class")
            && pair[1].kind == crate::build::lex::Kind::Ident
            && pair[1].text == name
    })?;
    // Walk back over that declaration's decorator run: `@Name`, `@Name(…)`, `export`, `default`.
    let mut back = declaration;
    // The argument list the walk just skipped, belonging to the decorator name that follows it.
    let mut arguments: Option<(usize, usize)> = None;
    loop {
        let previous = tokens.get(back.checked_sub(1)?)?;
        if previous.kind == crate::build::lex::Kind::Ident
            && (previous.text == "export" || previous.text == "default")
        {
            back -= 1;
            continue;
        }
        if previous.is_punct(')') {
            let open = matching_parenthesis(&tokens, back - 1)?;
            arguments = Some((open, back - 1));
            back = open;
            continue;
        }
        if previous.kind == crate::build::lex::Kind::Ident
            && back >= 2
            && tokens[back - 2].is_punct('@')
        {
            if previous.text == "Component" {
                // `@Component` on its own takes no options at all.
                let (open, close) = arguments?;
                return freeze_option_value(source, &tokens[open + 1..close]);
            }
            arguments = None;
            back -= 2;
            continue;
        }
        return None;
    }
}

/// The index of the `(` matching the `)` at `close`.
fn matching_parenthesis(tokens: &[crate::build::lex::Token<'_>], close: usize) -> Option<usize> {
    if !tokens.get(close)?.is_punct(')') {
        return None;
    }
    let mut depth = 0usize;
    let mut index = close;
    loop {
        let token = tokens.get(index)?;
        if token.is_punct(')') {
            depth += 1;
        } else if token.is_punct('(') {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
        index = index.checked_sub(1)?;
    }
}

/// The `freezeWhenInactive` property of one `@Component(…)` argument list, as written.
fn freeze_option_value(source: &str, arguments: &[crate::build::lex::Token<'_>]) -> Option<String> {
    const KEY: &str = "freezeWhenInactive";
    // The option object literal. `@Component(options)` names a variable and has no property here.
    let object = arguments.iter().position(|token| token.is_punct('{'))?;
    let mut depth = 0i32;
    let mut index = object + 1;
    while let Some(token) = arguments.get(index) {
        if token.is_punct('{') || token.is_punct('(') || token.is_punct('[') {
            depth += 1;
            index += 1;
            continue;
        }
        if token.is_punct('}') || token.is_punct(')') || token.is_punct(']') {
            if depth == 0 {
                return None;
            }
            depth -= 1;
            index += 1;
            continue;
        }
        let names_key = match token.kind {
            crate::build::lex::Kind::Ident => token.text == KEY,
            // The reference compares the property name's text, which a quoted key carries too.
            crate::build::lex::Kind::Str => {
                token.text.trim_matches(|c| c == '\'' || c == '"') == KEY
            }
            _ => false,
        };
        let assignment = depth == 0
            && names_key
            && arguments
                .get(index + 1)
                .is_some_and(|next| next.is_punct(':'));
        if assignment {
            let first = arguments.get(index + 2)?;
            let start = first.start;
            let mut end = first.end;
            let mut depth = 0i32;
            let mut inner = index + 2;
            while let Some(token) = arguments.get(inner) {
                if token.is_punct('{') || token.is_punct('(') || token.is_punct('[') {
                    depth += 1;
                } else if token.is_punct('}') || token.is_punct(')') || token.is_punct(']') {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                } else if depth == 0 && token.is_punct(',') {
                    break;
                }
                end = token.end;
                inner += 1;
            }
            // The decorator is read from this same source, so the offsets are its own.
            if !source.is_char_boundary(start) || !source.is_char_boundary(end) {
                return None;
            }
            return Some(source[start..end].trim().to_string());
        }
        index += 1;
    }
    None
}

/// `@Reusable({ memoryOptimizationStrategy: … })` on the struct named `name`: the initializer the
/// reference passes to `super["__setReusableMemOptStrategy__Internal"](…)`.
///
/// `process_component_class.js` settles this in `processMembers`, right beside the freeze flag:
/// `decoratorAssignParamsForReusable` runs `isReuseMemOptComponents` over the struct's **own**
/// decorator nodes, which accepts any property assignment named `memoryOptimizationStrategy`
/// (`pre_define.DECORATOR_COMPONENT_REUSEMEMOPT`) and keeps its initializer
/// (`a.memOptParam = t.initializer`); `decoratorComponentParamForReusable` then drops that same
/// node into the guarded call, so the argument is the expression as written. There is no version
/// gate on it — the `isCompatibleVersionOverTarget(26)` in the same expression guards
/// `createResetStateVarsOnReuseForV1`, not this guard.
///
/// Two properties of that read are kept here:
/// - The whole decorator run is searched, not just `@Reusable`: the reference hands
///   `decoratorAssignParamsForReusable` every decorator of the struct (`getAllDecorators`), and
///   the first one carrying the property wins.
/// - The guard belongs to the declaring struct, so a plain `@Component` sharing the file with a
///   reused child reads `None`.
pub(crate) fn reuse_mem_opt_option(source: &str, name: &str) -> Option<String> {
    let tokens: Vec<crate::build::lex::Token<'_>> = crate::build::lex::tokenize(source)
        .into_iter()
        .filter(|token| token.kind != crate::build::lex::Kind::Comment)
        .collect();
    // This struct's own declaration (the prepared source spells `struct` as `class`).
    let declaration = tokens.windows(2).position(|pair| {
        pair[0].kind == crate::build::lex::Kind::Ident
            && (pair[0].text == "struct" || pair[0].text == "class")
            && pair[1].kind == crate::build::lex::Kind::Ident
            && pair[1].text == name
    })?;
    // Walk back over that declaration's decorator run: `@Name`, `@Name(…)`, `export`, `default`.
    let mut back = declaration;
    // The argument list the walk just skipped, belonging to the decorator name that follows it.
    let mut arguments: Option<(usize, usize)> = None;
    loop {
        let previous = tokens.get(back.checked_sub(1)?)?;
        if previous.kind == crate::build::lex::Kind::Ident
            && (previous.text == "export" || previous.text == "default")
        {
            back -= 1;
            continue;
        }
        if previous.is_punct(')') {
            let open = matching_parenthesis(&tokens, back - 1)?;
            arguments = Some((open, back - 1));
            back = open;
            continue;
        }
        if previous.kind == crate::build::lex::Kind::Ident
            && back >= 2
            && tokens[back - 2].is_punct('@')
        {
            // Every decorator of the run is asked, as `getAllDecorators` is; a decorator without
            // an argument list has no property to hand over.
            if let Some((open, close)) = arguments {
                if let Some(value) = mem_opt_value(source, &tokens[open + 1..close]) {
                    return Some(value);
                }
            }
            arguments = None;
            back -= 2;
            continue;
        }
        return None;
    }
}

/// The `memoryOptimizationStrategy` property of one decorator argument list, as written.
///
/// The walk is `freeze_option_value`'s with the other property name; it is kept separate rather
/// than parameterised so that the freeze read stays exactly as measured.
fn mem_opt_value(source: &str, arguments: &[crate::build::lex::Token<'_>]) -> Option<String> {
    const KEY: &str = "memoryOptimizationStrategy";
    // The option object literal. `@Reusable(options)` names a variable and has no property here.
    let object = arguments.iter().position(|token| token.is_punct('{'))?;
    let mut depth = 0i32;
    let mut index = object + 1;
    while let Some(token) = arguments.get(index) {
        if token.is_punct('{') || token.is_punct('(') || token.is_punct('[') {
            depth += 1;
            index += 1;
            continue;
        }
        if token.is_punct('}') || token.is_punct(')') || token.is_punct(']') {
            if depth == 0 {
                return None;
            }
            depth -= 1;
            index += 1;
            continue;
        }
        let names_key = match token.kind {
            crate::build::lex::Kind::Ident => token.text == KEY,
            // The reference compares the property name's text, which a quoted key carries too.
            crate::build::lex::Kind::Str => {
                token.text.trim_matches(|c| c == '\'' || c == '"') == KEY
            }
            _ => false,
        };
        let assignment = depth == 0
            && names_key
            && arguments
                .get(index + 1)
                .is_some_and(|next| next.is_punct(':'));
        if assignment {
            let first = arguments.get(index + 2)?;
            let start = first.start;
            let mut end = first.end;
            let mut depth = 0i32;
            let mut inner = index + 2;
            while let Some(token) = arguments.get(inner) {
                if token.is_punct('{') || token.is_punct('(') || token.is_punct('[') {
                    depth += 1;
                } else if token.is_punct('}') || token.is_punct(')') || token.is_punct(']') {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                } else if depth == 0 && token.is_punct(',') {
                    break;
                }
                end = token.end;
                inner += 1;
            }
            // The decorator is read from this same source, so the offsets are its own.
            if !source.is_char_boundary(start) || !source.is_char_boundary(end) {
                return None;
            }
            return Some(source[start..end].trim().to_string());
        }
        index += 1;
    }
    None
}










#[cfg(test)]
mod tests {
    use super::{file_facts, freeze_when_inactive_option, is_simple_type_text, reuse_mem_opt_option};

    /// The file-level flag and the declared names come from the decorator, whatever modifier
    /// the declaration carries (`process_component_class.js` `isBuilderOrLocalBuilder`).
    #[test]
    fn a_local_builder_declaration_names_its_method() {
        let source = "@ComponentV2\nstruct X {\n  @LocalBuilder\n  private title(g: string) {\n    Text(g)\n  }\n}\n";
        let local = file_facts(source);
        assert!(local.present);
        assert!(local.names.contains("title"), "{:?}", local.names);
    }

    /// `@Builder` is the other decorator: it keeps the `parent = null` method form, so it must
    /// not turn the file flag on (`validate_ui_syntax.js` `setLocalBuilderInFile` compares the
    /// decorator name, not a substring).
    #[test]
    fn a_plain_builder_is_not_a_local_builder() {
        let source =
            "@Component\nstruct X {\n  @Builder\n  badge(t: string) {\n    Text(t)\n  }\n}\n";
        let local = file_facts(source);
        assert!(!local.present);
        assert!(local.names.is_empty());
    }

    /// The same characters in a comment or a string are not a declaration.
    #[test]
    fn a_comment_or_string_is_not_a_declaration() {
        let source = "// @LocalBuilder\nconst s = \"@LocalBuilder\\n  ghost()\";\n";
        let local = file_facts(source);
        assert!(!local.present);
        assert!(local.names.is_empty());
    }

    /// `@ReusableV2` names a struct, in either decorator order; the flag drives the one
    /// per-file reflect helper (`process_ui_syntax.js` `hasReusableV2`).
    #[test]
    fn a_reusable_v2_struct_sets_the_file_flag() {
        assert!(file_facts("@ComponentV2\n@ReusableV2\nstruct X {}\n").has_reusable_v2);
        assert!(file_facts("@ReusableV2\n@ComponentV2\nstruct X {}\n").has_reusable_v2);
        assert!(!file_facts("@ComponentV2\nstruct X {}\n").has_reusable_v2);
    }

    /// The decorator only counts on a struct: the same characters in a comment, a string or on
    /// a class are not a declaration.
    #[test]
    fn a_reusable_v2_decorator_elsewhere_is_not_a_struct() {
        assert!(!file_facts("// @ReusableV2\nstruct X {}\n").has_reusable_v2);
        assert!(!file_facts("const s = \"@ReusableV2 struct X\";\n").has_reusable_v2);
        assert!(!file_facts("@ReusableV2\nclass X {}\n").has_reusable_v2);
    }

    /// A field whose declared type is a local alias is judged by the alias body, not by the
    /// name (`fixtures/observed-property-kind`, measured 2026-11-07): a string-literal union, a
    /// `boolean` (the checker's `true | false` union) and an enum are simple; a stand-alone
    /// `number`/`string` reached through the alias is not.
    #[test]
    fn an_alias_is_judged_by_its_body() {
        let source = "type L = 'a' | 'b'\ntype B = boolean\ntype E = LocalKind\ntype N = number\ntype S = string\ntype T = string | number\nenum LocalKind {\n  A = 1\n}\n";
        let facts = file_facts(source);
        assert!(
            is_simple_type_text(Some("L"), &facts),
            "string-literal union alias"
        );
        assert!(is_simple_type_text(Some("B"), &facts), "boolean alias");
        assert!(is_simple_type_text(Some("E"), &facts), "enum alias");
        assert!(
            is_simple_type_text(Some("T"), &facts),
            "primitive union alias"
        );
        assert!(!is_simple_type_text(Some("N"), &facts), "number alias");
        assert!(!is_simple_type_text(Some("S"), &facts), "string alias");
    }

    /// An alias body that is not a union, a `boolean` or an enum names an object.
    #[test]
    fn an_object_alias_is_not_simple() {
        let source = "class C {}\ntype O = C\ntype A = C[]\n";
        let facts = file_facts(source);
        assert!(!is_simple_type_text(Some("O"), &facts));
        assert!(!is_simple_type_text(Some("A"), &facts));
    }

    /// A type name the file does not declare is read from the project table, and a name the
    /// file does declare wins over it (`fixtures/observed-property-kind-import`).
    #[test]
    fn the_project_table_answers_for_imported_names() {
        let table = super::collect_type_declarations(&[
            "export enum Kind {\n  A = 1\n}\nexport type Alias = 'x' | 'y';\nexport type Num = number;\nexport class Obj {}\nexport interface Shape {\n  a: string\n}\n".to_string(),
        ]);
        super::set_project_types(&table);
        let facts = file_facts("struct X {}\n");
        assert!(
            super::is_simple_type_text(Some("Kind"), &facts),
            "imported enum"
        );
        assert!(
            super::is_simple_type_text(Some("Alias"), &facts),
            "imported alias union"
        );
        assert!(
            super::is_simple_type_text(Some("Alias | undefined"), &facts),
            "nullable imported alias"
        );
        assert!(
            !super::is_simple_type_text(Some("Num"), &facts),
            "imported number alias"
        );
        assert!(
            !super::is_simple_type_text(Some("Obj"), &facts),
            "imported class"
        );
        assert!(
            !super::is_simple_type_text(Some("Shape"), &facts),
            "imported interface"
        );
        // 文件自己声明的名字优先：同名类是对象，即使项目表里是 enum。
        let local = file_facts("class Kind {}\nstruct X {}\n");
        assert!(
            !super::is_simple_type_text(Some("Kind"), &local),
            "local class wins"
        );
        super::set_project_types(&[]);
    }

    /// 同名但声明不同时整条丢：用点处无法判断指哪一个。
    #[test]
    fn a_name_declared_twice_is_dropped() {
        let table = super::collect_type_declarations(&[
            "export enum Dup {\n  A = 1\n}\n".to_string(),
            "export type Dup = 'x' | 'y';\n".to_string(),
        ]);
        assert!(table.is_empty(), "{table:?}");
        let same = super::collect_type_declarations(&[
            "export type Same = 'x' | 'y';\n".to_string(),
            "export type Same = 'x' | 'y';\n".to_string(),
        ]);
        assert_eq!(same.len(), 1, "同一个声明出现两次不算冲突");
    }


    /// A union of primitives is simple while a union with `undefined` is not: `getDeclarationType`
    /// drops the nullable members first and then judges the survivors, so `string | number` keeps
    /// two primitive members (`isBasicType`) and `number | undefined` is left with one type node
    /// that carries no `EnumLike` flag (measured 2026-11-07, `fixtures/state-type-shapes`).
    #[test]
    fn a_union_of_primitives_is_simple_and_a_nullable_one_is_not() {
        let facts = file_facts("enum Kind { A }\n");
        assert!(is_simple_type_text(Some("string | number"), &facts));
        assert!(!is_simple_type_text(Some("number | undefined"), &facts));
    }

    /// A stand-alone literal type is not one of `simpleTypes` and the checker path rejects it;
    /// the same literals in a union are simple because each member is a basic type.
    #[test]
    fn a_bare_literal_type_is_not_simple_but_a_literal_union_is() {
        let facts = file_facts("");
        assert!(!is_simple_type_text(Some("'a'"), &facts));
        assert!(is_simple_type_text(Some("'a' | 'b'"), &facts));
    }

    /// One survivor after dropping `undefined` is read as a stand-alone type node: an enum is
    /// simple, a class is not.
    #[test]
    fn a_nullable_enum_is_simple_and_a_nullable_class_is_not() {
        let facts = file_facts("enum Kind { A }\n");
        assert!(is_simple_type_text(Some("Kind | undefined"), &facts));
        assert!(is_simple_type_text(Some("Kind"), &facts));
        assert!(!is_simple_type_text(Some("Model | undefined"), &facts));
    }

    /// The guard belongs to the struct that declares the option: a plain `@Component` sharing the
    /// file with a frozen child has no option object, or one without the property.
    #[test]
    fn only_the_declaring_struct_has_the_freeze_option() {
        let source = "@Entry\n@Component\nstruct Parent {}\n\n@Component({ freezeWhenInactive: true })\nstruct Child {}\n";
        assert_eq!(
            freeze_when_inactive_option(source, "Child").as_deref(),
            Some("true")
        );
        assert_eq!(freeze_when_inactive_option(source, "Parent"), None);
    }

    /// `@Reusable({ memoryOptimizationStrategy: … })` is read off the struct's own decorator run,
    /// and what the constructor hands to the base class is the initializer as written.
    #[test]
    fn the_reuse_memory_strategy_is_passed_through_as_written() {
        let source = "@Component\nstruct Plain {}\n\n@Reusable({ memoryOptimizationStrategy: ReusableMemOptStrategy.DEFAULT })\n@Component\nstruct Reused {}\n";
        assert_eq!(
            reuse_mem_opt_option(source, "Reused").as_deref(),
            Some("ReusableMemOptStrategy.DEFAULT")
        );
        assert_eq!(reuse_mem_opt_option(source, "Plain"), None);
        // `@Reusable` on its own names no strategy.
        assert_eq!(
            reuse_mem_opt_option("@Reusable\n@Component\nstruct Bare {}\n", "Bare"),
            None
        );
    }

    /// The reference asks every decorator of the struct (`getAllDecorators`), so the property is
    /// found wherever it sits in the run, and a quoted key carries the same text it compares.
    #[test]
    fn the_reuse_memory_strategy_is_found_anywhere_in_the_decorator_run() {
        let source =
            "@Reusable({ memoryOptimizationStrategy: strategy })\n@Component\nstruct First {}\n";
        assert_eq!(
            reuse_mem_opt_option(source, "First").as_deref(),
            Some("strategy")
        );
        let quoted = "@Reusable({ \"memoryOptimizationStrategy\": ReusableMemOptStrategy.HIGH })\n@Component\nstruct Quoted {}\n";
        assert_eq!(
            reuse_mem_opt_option(quoted, "Quoted").as_deref(),
            Some("ReusableMemOptStrategy.HIGH")
        );
    }

    /// The value is the property's own initializer — the reference passes that node through — and
    /// the property is found wherever it sits in the object, quoted key included.
    #[test]
    fn the_freeze_option_keeps_the_initializer_as_written() {
        let source = "@Component({ freezeWhenInactive: flag })\nstruct A {}\n";
        assert_eq!(
            freeze_when_inactive_option(source, "A").as_deref(),
            Some("flag")
        );
        let source = "@Component({ freezeWhenInactive: false })\nstruct B {}\n";
        assert_eq!(
            freeze_when_inactive_option(source, "B").as_deref(),
            Some("false")
        );
        let source = "@Component({ reusePool: ReusePool.PER_INSTANCE, freezeWhenInactive: a ? b : c })\nstruct C {}\n";
        assert_eq!(
            freeze_when_inactive_option(source, "C").as_deref(),
            Some("a ? b : c")
        );
        let source = "@Component({ 'freezeWhenInactive': true })\nstruct D {}\n";
        assert_eq!(
            freeze_when_inactive_option(source, "D").as_deref(),
            Some("true")
        );
    }

    /// `@Component` spelled ahead of `export`, and the shorthands that carry no assignment: the
    /// reference reads a property assignment only, so a shorthand and a bare variable argument
    /// both emit nothing.
    #[test]
    fn a_bare_decorator_argument_or_a_shorthand_has_no_option() {
        let source = "@Entry @Component({ freezeWhenInactive: true }) export struct E {}\n";
        assert_eq!(
            freeze_when_inactive_option(source, "E").as_deref(),
            Some("true")
        );
        let source = "const freezeWhenInactive = true;\n@Component(options)\nstruct F {}\n";
        assert_eq!(freeze_when_inactive_option(source, "F"), None);
        // `@ComponentV2` never emits the guard: the reference builds it in the V1 class body
        // only, so its options are not read here even when they name the property.
        let source = "@ComponentV2({ freezeWhenInactive: true })\nstruct G {}\n";
        assert_eq!(freeze_when_inactive_option(source, "G"), None);
    }
}

// ============================================================================
// R7C rebuild (2026-12-07): the AIM direct construction the L0 checkout lost.
// Every shape mirrors the text emitters above (and in process_component_member.rs)
// statement for statement; the AIM-EXPAND gate judges the result at abc bytes.
// Comments are trivia and never reach abc, so the carried-comment blocks the text
// emitters print have no counterpart here.
// ============================================================================

use crate::aim::node as aim;
use crate::build::lower::ets2aim::span::synthetic_span;
use crate::build::stage::utils::FieldInfo;

/// One written expression text answered from the typed tree (`expression_lookup`).
pub(crate) type Expressions<'a> = &'a dyn Fn(&str) -> Option<aim::Expression>;

pub(crate) fn aim_span() -> aim::AimSpan {
    synthetic_span()
}

pub(crate) fn aim_ident(name: &str) -> aim::Expression {
    aim::Expression::Identifier(aim::Identifier {
        name: name.to_string(),
        span: aim_span(),
    })
}

pub(crate) fn aim_string(value: &str) -> aim::Expression {
    aim::Expression::String(aim::StringLiteral {
        value: value.to_string(),
        span: aim_span(),
    })
}

pub(crate) fn aim_numeric(raw: &str) -> aim::Expression {
    aim::Expression::Numeric(aim::NumericLiteral {
        raw: raw.to_string(),
        span: aim_span(),
    })
}

fn aim_bool(value: bool) -> aim::Expression {
    aim::Expression::Boolean(aim::BooleanLiteral {
        value,
        span: aim_span(),
    })
}

pub(crate) fn aim_this() -> aim::Expression {
    aim::Expression::This(aim::ThisExpression { span: aim_span() })
}

pub(crate) fn aim_undefined() -> aim::Expression {
    aim_ident("undefined")
}

pub(crate) fn aim_member(object: aim::Expression, property: &str) -> aim::Expression {
    aim::Expression::StaticMember(aim::StaticMemberExpression {
        object: Box::new(object),
        property: property.to_string(),
        optional: false,
        span: aim_span(),
    })
}

fn aim_computed_member(object: aim::Expression, expression: aim::Expression) -> aim::Expression {
    aim::Expression::ComputedMember(aim::ComputedMemberExpression {
        object: Box::new(object),
        expression: Box::new(expression),
        optional: false,
        span: aim_span(),
    })
}

pub(crate) fn aim_call(
    callee: aim::Expression,
    arguments: Vec<aim::Expression>,
) -> aim::Expression {
    aim::Expression::Call(aim::CallExpression {
        callee: Box::new(callee),
        arguments: arguments
            .into_iter()
            .map(aim::Argument::Expression)
            .collect(),
        optional: false,
        span: aim_span(),
    })
}

pub(crate) fn aim_expr(expression: aim::Expression) -> aim::Statement {
    aim::Statement::Expression(aim::ExpressionStatement {
        expression,
        span: aim_span(),
    })
}

pub(crate) fn aim_block(statements: Vec<aim::Statement>) -> aim::Block {
    aim::Block {
        directives: Vec::new(),
        statements,
        span: aim_span(),
    }
}

pub(crate) fn aim_assign(left: aim::Expression, right: aim::Expression) -> aim::Statement {
    aim_expr(aim::Expression::Assignment(aim::AssignmentExpression {
        left: aim::AssignmentTarget::Expression(Box::new(left)),
        operator: "=".to_string(),
        right: Box::new(right),
        span: aim_span(),
    }))
}

pub(crate) fn aim_binary(
    left: aim::Expression,
    operator: &str,
    right: aim::Expression,
) -> aim::Expression {
    aim::Expression::Binary(aim::BinaryExpression {
        left: Box::new(left),
        operator: operator.to_string(),
        right: Box::new(right),
        span: aim_span(),
    })
}

pub(crate) fn aim_logical(
    left: aim::Expression,
    operator: &str,
    right: aim::Expression,
) -> aim::Expression {
    aim::Expression::Logical(aim::LogicalExpression {
        left: Box::new(left),
        operator: operator.to_string(),
        right: Box::new(right),
        span: aim_span(),
    })
}

fn aim_super() -> aim::Expression {
    aim::Expression::Super(aim::Super { span: aim_span() })
}

fn aim_typeof(argument: aim::Expression) -> aim::Expression {
    aim::Expression::Unary(aim::UnaryExpression {
        operator: "typeof".to_string(),
        argument: Box::new(argument),
        span: aim_span(),
    })
}

pub(crate) fn aim_if(test: aim::Expression, body: Vec<aim::Statement>) -> aim::Statement {
    aim::Statement::If(aim::IfStatement {
        test,
        consequent: Box::new(aim::Statement::Block(aim_block(body))),
        alternate: None,
        span: aim_span(),
    })
}

pub(crate) fn aim_param(name: &str) -> aim::Parameter {
    aim::Parameter {
        binding: aim::BindingPattern::Identifier(name.to_string()),
        type_facts: aim::TypeFacts::none(),
        default: None,
        rest: false,
        optional: false,
        accessibility: None,
        readonly: false,
        is_override: false,
        span: aim_span(),
    }
}

pub(crate) fn aim_param_typed(name: &str, type_text: &str) -> aim::Parameter {
    let mut parameter = aim_param(name);
    parameter.type_facts =
        crate::build::stage::process_component_member::aim_type_position(Some(type_text)).0;
    parameter
}

fn aim_param_default(name: &str, default: aim::Expression) -> aim::Parameter {
    let mut parameter = aim_param(name);
    parameter.default = Some(default);
    parameter
}

pub(crate) fn aim_method(
    key: &str,
    params: Vec<aim::Parameter>,
    statements: Vec<aim::Statement>,
) -> aim::MethodDefinition {
    aim::MethodDefinition {
        kind: aim::MethodKind::Method,
        key: key.to_string(),
        computed: false,
        params,
        return_type_facts: aim::TypeFacts::none(),
        body: Some(aim_block(statements)),
        is_static: false,
        is_abstract: false,
        is_async: false,
        is_generator: false,
        accessibility: None,
        decorators: Vec::new(),
        span: aim_span(),
    }
}

fn aim_constructor(
    params: Vec<aim::Parameter>,
    statements: Vec<aim::Statement>,
) -> aim::MethodDefinition {
    let mut method = aim_method("constructor", params, statements);
    method.kind = aim::MethodKind::Constructor;
    method
}

fn aim_arrow(params: Vec<aim::Parameter>, body: aim::ArrowBody) -> aim::Expression {
    aim::Expression::Arrow(aim::ArrowFunctionExpression {
        params,
        return_type_facts: aim::TypeFacts::none(),
        body,
        is_async: false,
        span: aim_span(),
    })
}

fn aim_empty_arrow() -> aim::Expression {
    aim_arrow(Vec::new(), aim::ArrowBody::Block(aim_block(Vec::new())))
}

/// `super["<name>"]` — the computed read the freeze / memory-strategy guards take.
fn super_member(name: &str) -> aim::Expression {
    aim_computed_member(aim_super(), aim_string(name))
}

/// The guard the reference opens the constructor with for a base-class hook:
/// `if (super["<name>"] && typeof super["<name>"] === "function") { super["<name>"](value); }`.
fn super_guard(name: &str, value: aim::Expression) -> aim::Statement {
    aim_if(
        aim_logical(
            super_member(name),
            "&&",
            aim_binary(
                aim_typeof(super_member(name)),
                "===",
                aim_string("function"),
            ),
        ),
        vec![aim_expr(aim_call(super_member(name), vec![value]))],
    )
}

/// The argument list `updateConsumeProperty` builds (`consume_call_args`), as nodes.
fn consume_args_aim(f: &FieldInfo, expressions: Expressions<'_>) -> Option<Vec<aim::Expression>> {
    let name = &f.name;
    let key = match (&f.key_value, &f.key_expr) {
        (Some(value), _) => aim_string(value),
        (None, Some(expr)) => expressions(expr)?,
        (None, None) => aim_string(name),
    };
    let mut arguments = vec![key, aim_string(name)];
    if let Some(initial) = f.initial.as_deref() {
        arguments.push(expressions(initial)?);
    }
    Some(arguments)
}

/// `addAddProvidedVar`, as nodes (`emit_add_provided_var`).
fn add_provided_var_aim(f: &FieldInfo, expressions: Expressions<'_>) -> Vec<aim::Statement> {
    let name = &f.name;
    let backstore = || aim_member(aim_this(), &format!("__{name}"));
    let register = |key: aim::Expression| {
        aim_expr(aim_call(
            aim_member(aim_this(), "addProvidedVar"),
            vec![key, backstore(), aim_bool(false)],
        ))
    };
    let alias = match (&f.key_value, &f.key_expr) {
        (Some(value), _) => Some(aim_string(value)),
        (None, Some(expr)) => expressions(expr),
        (None, None) => None,
    };
    match alias {
        Some(alias) => {
            let mut out = vec![register(alias)];
            let alias_text = f
                .key_value
                .as_deref()
                .or(f.key_expr.as_deref())
                .unwrap_or_default();
            if alias_text != name {
                out.push(register(aim_string(name)));
            }
            out
        }
        None => vec![register(aim_string(name))],
    }
}

/// One field's constructor statements (`emit_v1_field_init`), as nodes. A written
/// expression the typed lookup cannot answer drops the statement, the same way the
/// text emitter drops a storage member without a key; the gate judges the result.
fn v1_field_init_aim(
    f: &FieldInfo,
    facts: &FileFacts,
    expressions: Expressions<'_>,
) -> Vec<aim::Statement> {
    if f.is_static || crate::build::stage::process_component_member::custom_decorator_member(f) {
        return Vec::new();
    }
    let name = &f.name;
    let init_text = f.initial.as_deref().unwrap_or("undefined");
    let Some(decorator) = f.decorator() else {
        return match expressions(init_text) {
            Some(init) => vec![aim_assign(aim_member(aim_this(), name), init)],
            None => Vec::new(),
        };
    };
    let backstore = || aim_member(aim_this(), &format!("__{name}"));
    match decorator {
        "Consume" => match consume_args_aim(f, expressions) {
            Some(arguments) => vec![aim_assign(
                backstore(),
                aim_call(aim_member(aim_this(), "initializeConsume"), arguments),
            )],
            None => Vec::new(),
        },
        "StorageLink" | "StorageProp" => {
            let key = match (&f.key_value, &f.key_expr) {
                (Some(value), _) => Some(aim_string(value)),
                (None, Some(expr)) => expressions(expr),
                _ => None,
            };
            match (key, expressions(init_text)) {
                (Some(key), Some(init)) => {
                    let maker = if decorator == "StorageProp" {
                        "createStorageProp"
                    } else {
                        "createStorageLink"
                    };
                    vec![aim_assign(
                        backstore(),
                        aim_call(
                            aim_member(aim_this(), maker),
                            vec![key, init, aim_string(name)],
                        ),
                    )]
                }
                _ => Vec::new(),
            }
        }
        "LocalStorageLink" | "LocalStorageProp" => Vec::new(),
        _ => {
            let simple = is_simple_type_text(f.type_text.as_deref(), facts);
            let class = crate::build::ets_compile::observed_class(decorator, simple);
            let seed = match decorator {
                "Prop" | "Link" | "ObjectLink" => Some(aim_member(aim_ident("params"), name)),
                _ => expressions(init_text),
            };
            let mut out = Vec::new();
            if let Some(seed) = seed {
                out.push(aim_assign(
                    backstore(),
                    aim::Expression::New(aim::NewExpression {
                        callee: Box::new(aim_ident(class)),
                        arguments: vec![seed, aim_this(), aim_string(name)],
                        span: aim_span(),
                    }),
                ));
            }
            if decorator == "Provide" {
                out.extend(add_provided_var_aim(f, expressions));
            }
            out
        }
    }
}

/// The V1 constructor (`emit_v1_class`'s constructor block), as nodes.
pub(crate) fn constructor_aim(
    comp: &ComponentInfo,
    local: &FileFacts,
    expressions: Expressions<'_>,
) -> aim::MethodDefinition {
    let mut body = vec![
        aim_expr(aim_call(
            aim_super(),
            vec![
                aim_ident("parent"),
                aim_ident("__localStorage"),
                aim_ident("elmtId"),
                aim_ident("extraInfo"),
            ],
        )),
        aim_if(
            aim_binary(
                aim_typeof(aim_ident("paramsLambda")),
                "===",
                aim_string("function"),
            ),
            vec![aim_assign(
                aim_member(aim_this(), "paramsGenerator_"),
                aim_ident("paramsLambda"),
            )],
        ),
    ];
    if let Some(freeze) = &comp.freeze_when_inactive {
        if let Some(value) = expressions(freeze) {
            body.push(super_guard("initAllowComponentFreeze", value));
        }
    }
    for f in &comp.fields {
        body.extend(v1_field_init_aim(f, local, expressions));
    }
    if let Some(strategy) = &comp.mem_opt_strategy {
        if let Some(value) = expressions(strategy) {
            body.push(super_guard("__setReusableMemOptStrategy__Internal", value));
        }
    }
    body.push(aim_expr(aim_call(
        aim_member(aim_this(), "setInitiallyProvidedValue"),
        vec![aim_ident("params")],
    )));
    for f in &comp.fields {
        if let Some(watcher) = &f.watch_method {
            body.push(aim_expr(aim_call(
                aim_member(aim_this(), "declareWatch"),
                vec![aim_string(&f.name), aim_member(aim_this(), watcher)],
            )));
        }
    }
    body.push(aim_expr(aim_call(
        aim_member(
            aim_this(),
            crate::build::stage::pre_define::FINALIZE_CONSTRUCTION,
        ),
        Vec::new(),
    )));
    aim_constructor(
        vec![
            aim_param("parent"),
            aim_param("params"),
            aim_param("__localStorage"),
            aim_param_default(
                "elmtId",
                aim::Expression::Unary(aim::UnaryExpression {
                    operator: "-".to_string(),
                    argument: Box::new(aim_numeric("1")),
                    span: aim_span(),
                }),
            ),
            aim_param_default("paramsLambda", aim_undefined()),
            aim_param("extraInfo"),
        ],
        body,
    )
}

/// `setInitiallyProvidedValue` (`emit_v1_initial_params`), as nodes.
pub(crate) fn initial_params_aim(
    comp: &ComponentInfo,
    expressions: Expressions<'_>,
) -> aim::MethodDefinition {
    let mut body = Vec::new();
    for f in comp.fields.iter().filter(|f| !f.is_static) {
        let name = &f.name;
        let params_name = || aim_member(aim_ident("params"), name);
        let this_name = || aim_member(aim_this(), name);
        let backstore = || aim_member(aim_this(), &format!("__{name}"));
        match f.decorator() {
            Some("State" | "Provide") | None => {
                body.push(aim_if(
                    aim_binary(params_name(), "!==", aim_undefined()),
                    vec![aim_assign(this_name(), params_name())],
                ));
            }
            Some("Prop") => {
                if let Some(initial) = f.initial.as_deref().and_then(expressions) {
                    body.push(aim_if(
                        aim_binary(params_name(), "===", aim_undefined()),
                        vec![aim_expr(aim_call(
                            aim_member(backstore(), "set"),
                            vec![initial],
                        ))],
                    ));
                }
            }
            Some("ObjectLink") => {
                body.push(aim_expr(aim_call(
                    aim_member(backstore(), "set"),
                    vec![params_name()],
                )));
            }
            _ => {}
        }
    }
    aim_method(
        "setInitiallyProvidedValue",
        vec![aim_param_typed("params", &format!("{}_Params", comp.name))],
        body,
    )
}

/// `updateStateVars` (`emit_v1_update_state_vars`), as nodes.
pub(crate) fn update_state_vars_aim(comp: &ComponentInfo) -> aim::MethodDefinition {
    let mut body = Vec::new();
    for f in comp.fields.iter().filter(|f| !f.is_static) {
        let name = &f.name;
        let backstore = || aim_member(aim_this(), &format!("__{name}"));
        let params_name = || aim_member(aim_ident("params"), name);
        match f.decorator() {
            Some("Prop") => body.push(aim_expr(aim_call(
                aim_member(backstore(), "reset"),
                vec![params_name()],
            ))),
            Some("ObjectLink") => body.push(aim_expr(aim_call(
                aim_member(backstore(), "set"),
                vec![params_name()],
            ))),
            _ => {}
        }
    }
    aim_method(
        "updateStateVars",
        vec![aim_param_typed("params", &format!("{}_Params", comp.name))],
        body,
    )
}

/// `purgeVariableDependenciesOnElmtId` (`emit_v1_class`), as nodes.
pub(crate) fn purge_aim(comp: &ComponentInfo) -> aim::MethodDefinition {
    let body = comp
        .fields
        .iter()
        .filter(|f| f.decorator().is_some())
        .map(|f| {
            aim_expr(aim_call(
                aim_member(
                    aim_member(aim_this(), &format!("__{}", f.name)),
                    "purgeDependencyOnElmtId",
                ),
                vec![aim_ident("rmElmtId")],
            ))
        })
        .collect();
    aim_method(
        "purgeVariableDependenciesOnElmtId",
        vec![aim_param("rmElmtId")],
        body,
    )
}

/// `aboutToBeDeleted` (`emit_v1_class`), as nodes.
pub(crate) fn about_to_be_deleted_aim(comp: &ComponentInfo) -> aim::MethodDefinition {
    let mut body: Vec<aim::Statement> = comp
        .fields
        .iter()
        .filter(|f| f.decorator().is_some())
        .map(|f| {
            aim_expr(aim_call(
                aim_member(
                    aim_member(aim_this(), &format!("__{}", f.name)),
                    "aboutToBeDeleted",
                ),
                Vec::new(),
            ))
        })
        .collect();
    body.push(aim_expr(aim_call(
        aim_member(
            aim_call(
                aim_member(aim_ident("SubscriberManager"), "Get"),
                Vec::new(),
            ),
            "delete",
        ),
        vec![aim_call(aim_member(aim_this(), "id__"), Vec::new())],
    )));
    body.push(aim_expr(aim_call(
        aim_member(aim_this(), "aboutToBeDeletedInternal"),
        Vec::new(),
    )));
    aim_method("aboutToBeDeleted", Vec::new(), body)
}

/// `updateRecycleElmtId` (`emit_v1_class`, `@Reusable` only), as nodes.
pub(crate) fn update_recycle_elmt_id_aim(comp: &ComponentInfo) -> Option<aim::MethodDefinition> {
    if !comp.is_reusable {
        return None;
    }
    let body = comp
        .fields
        .iter()
        .filter(|f| f.decorator().is_some())
        .map(|f| {
            aim_expr(aim_call(
                aim_member(
                    aim_member(aim_this(), &format!("__{}", f.name)),
                    "updateElmtId",
                ),
                vec![aim_ident("oldElmtId"), aim_ident("newElmtId")],
            ))
        })
        .collect();
    Some(aim_method(
        "updateRecycleElmtId",
        vec![aim_param("oldElmtId"), aim_param("newElmtId")],
        body,
    ))
}

/// The member slots `emit_members` walks, in the order the struct wrote them.
pub(crate) fn member_slots(comp: &ComponentInfo) -> Vec<(usize, &'static str)> {
    let mut slots: Vec<(usize, &'static str)> = Vec::new();
    for offset in &comp.method_offsets {
        slots.push((*offset, "method"));
    }
    for method in &comp.struct_builder_methods {
        slots.push((method.offset, "builder"));
    }
    for field in &comp.fields {
        slots.push((field.offset, "field"));
    }
    slots.push((comp.build_offset, "render"));
    slots.sort_by_key(|(offset, _)| *offset);
    slots
}

/// `rerender` (`emit_rerender`), as nodes.
pub(crate) fn rerender_aim(local: &FileFacts) -> aim::MethodDefinition {
    let stack = || aim_member(aim_ident("PUV2ViewBase"), "contextStack");
    let mut body = Vec::new();
    if local.present {
        body.push(aim_expr(aim_logical(
            stack(),
            "&&",
            aim_call(aim_member(stack(), "push"), vec![aim_this()]),
        )));
    }
    body.push(aim_expr(aim_call(
        aim_member(aim_this(), "updateDirtyElements"),
        Vec::new(),
    )));
    if local.present {
        body.push(aim_expr(aim_logical(
            stack(),
            "&&",
            aim_call(aim_member(stack(), "pop"), Vec::new()),
        )));
    }
    aim_method("rerender", Vec::new(), body)
}

/// `resetStateVarsOnReuse` (`emit_v1_reset_state_vars`), as nodes.
pub(crate) fn reset_state_vars_aim(
    comp: &ComponentInfo,
    expressions: Expressions<'_>,
) -> aim::MethodDefinition {
    let mut body = Vec::new();
    for f in comp.fields.iter().filter(|f| !f.is_static) {
        if f.has("Consume") {
            if let Some(arguments) = consume_args_aim(f, expressions) {
                body.push(aim_expr(aim_call(
                    aim_member(aim_this(), "reInitializeConsume"),
                    arguments,
                )));
            }
        } else if f.has("StorageProp") || f.has("LocalStorageProp") {
            body.push(aim_expr(aim_call(
                aim_member(
                    aim_member(aim_this(), &format!("__{}", f.name)),
                    "resetSource",
                ),
                Vec::new(),
            )));
        }
    }
    for f in comp.fields.iter().filter(|f| f.has("Link")) {
        body.push(aim_expr(aim_call(
            aim_member(
                aim_member(aim_this(), &format!("__{}", f.name)),
                "resetSource",
            ),
            vec![aim_member(aim_ident("params"), &f.name)],
        )));
    }
    let mut method = aim_method(
        "resetStateVarsOnReuse",
        vec![aim_param_typed("params", "Object")],
        body,
    );
    method.accessibility = Some(aim::Accessibility::Public);
    method.return_type_facts =
        crate::build::stage::process_component_member::aim_type_position(Some("void")).0;
    method
}

/// `getEntryName` (`emit_entry_name`, `@Entry` only), as nodes.
pub(crate) fn entry_name_aim(comp: &ComponentInfo) -> Option<aim::MethodDefinition> {
    if !comp.is_entry {
        return None;
    }
    let mut method = aim_method(
        "getEntryName",
        Vec::new(),
        vec![aim::Statement::Return(aim::ReturnStatement {
            argument: Some(aim_string(&comp.name)),
            span: aim_span(),
        })],
    );
    method.is_static = true;
    method.return_type_facts =
        crate::build::stage::process_component_member::aim_type_position(Some("string")).0;
    Some(method)
}

/// `checkFinalizeConstruction`'s header polyfill, as nodes.
pub(crate) fn finalize_construction_header_aim() -> aim::Statement {
    let prototype = || aim_member(aim_ident("ViewPU"), "prototype");
    aim_if(
        aim::Expression::Unary(aim::UnaryExpression {
            operator: "!".to_string(),
            argument: Box::new(aim_binary(
                aim_string("finalizeConstruction"),
                "in",
                prototype(),
            )),
            span: aim_span(),
        }),
        vec![aim_expr(aim_call(
            aim_member(aim_ident("Reflect"), "set"),
            vec![
                prototype(),
                aim_string("finalizeConstruction"),
                aim_empty_arrow(),
            ],
        ))],
    )
}

/// `checkContextStack`'s header (`context_stack_header`), as nodes.
pub(crate) fn context_stack_header_aim() -> aim::Statement {
    let base = || aim_ident("PUV2ViewBase");
    let stack = || aim_member(base(), "contextStack");
    aim_if(
        aim_binary(stack(), "===", aim_undefined()),
        vec![aim_expr(aim_call(
            aim_member(aim_ident("Reflect"), "set"),
            vec![
                base(),
                aim_string("contextStack"),
                aim::Expression::Array(aim::ArrayExpression {
                    elements: Vec::new(),
                    span: aim_span(),
                }),
            ],
        ))],
    )
}

/// `createReusableV2ReflectFunction` (`reusable_v2_reflect_function`), as nodes.
pub(crate) fn reusable_v2_reflect_aim() -> aim::Statement {
    let prototype = || aim_member(aim_ident("BaseClass"), "prototype");
    let get_arrow = aim_arrow(
        Vec::new(),
        aim::ArrowBody::Expression(Box::new(aim_bool(true))),
    );
    let descriptor = aim::Expression::Object(aim::ObjectExpression {
        properties: vec![aim::ObjectProperty {
            kind: aim::PropertyKind::Init,
            key: Some("get".to_string()),
            computed: false,
            value: Some(get_arrow),
            method: false,
            shorthand: false,
            span: aim_span(),
        }],
        span: aim_span(),
    });
    let body = vec![aim_expr(aim_call(
        aim_member(aim_ident("Reflect"), "defineProperty"),
        vec![prototype(), aim_string("isReusable_"), descriptor],
    ))];
    aim::Statement::Declaration(aim::Declaration::Function(aim::FunctionDeclaration {
        name: "__ReusableV2_Inner_Decorator__".to_string(),
        is_declare: false,
        params: vec![aim_param("BaseClass")],
        return_type_facts: aim::TypeFacts::none(),
        body: Some(aim_block(body)),
        is_async: false,
        is_generator: false,
        decorators: Vec::new(),
        directives: aim::DirectiveFlags::default(),
        span: aim_span(),
    }))
}

/// One `_Params` interface (`emit_params`). The interface is a type-only declaration:
/// AIM keeps the name and the range, the member list has no runtime reading.
pub(crate) fn params_interface_aim(comp: &ComponentInfo) -> aim::Statement {
    aim::Statement::Declaration(aim::Declaration::Interface(aim::InterfaceDeclaration {
        name: format!("{}_Params", comp.name),
        span: aim_span(),
    }))
}
