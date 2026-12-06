//! C14 — the main entry's remaining reads on the typed tree (`--features syntax`).
//!
//! `FRONTEND-OXC-SURVEY.md` §4.1 C14: "stage syntax 臂集成，主入口与 early 六规则全由 typed
//! 回答". C9–C11 moved the checker's tables, its visitor and its UI helpers; what stayed on
//! `oxc` was the main entry's own parse and the helpers it feeds (`entry` / `external-component`
//! / `page-text` / `static-instance`, plus the mixed helpers' declaration reads). This module
//! answers those from the typed tree, so the syntax arm no longer builds an `oxc` program.
//!
//! ## 底座：同一份文本
//!
//! The `oxc` arm parses `parser_view(source)` — the loader's decorator shorthand masked to
//! spaces, `struct` rewritten to `class ` — and every helper below was written against that
//! program. The typed arm therefore parses **the same text**: `SyntaxTree::parse(&view)`. Two
//! consequences, both mechanical:
//!
//! * a construct the mask blanked is not in the tree either (`@Builder function tag()` keeps the
//!   function and loses the decorator in the view, so it loses it here too) — no per-node mask
//!   test is needed, the view is the filter;
//! * every offset in the tree is an offset in the source (the mask preserves length,
//!   `Growth::Forbidden`), so an anchor is copied without a shift.
//!
//! Where an `oxc` helper was handed the **original** `source` (for a text judgement such as
//! `declared_as_struct`, `mask_literals`, `declaration_keyword`), this module is handed the
//! original source as well: the tree comes from the view, the text judgements still read the
//! file's own bytes.
//!
//! ## 口径
//!
//! Every message string, every anchor rule and every inclusion set is copied from the `oxc`
//! helper named in the function's doc comment. The two arms are compared file by file by
//! `c14_entry_arms_agree_on_the_corpus` (this file's `tests` module), which is the gate this
//! batch adds; the difference between them is measured, not asserted.

use std::collections::{HashMap, HashSet};

use super::super::*;
use super::typed_walk;
use super::ui_typed::{self, UiFile};

use crate::syntax::ast::{ClassElementKind, Decorator, Item, ItemKind, SyntaxTree, Ty, TyForm};

/// The main entry on the typed base.
///
/// Same orchestration as `check_with_oxc_arm` (`ets_checker.rs`), with every `parsed.program`
/// read replaced by a [`Facts`] query. `None` from the typed parse is the "tree did not answer"
/// case, and it falls to the text-only path exactly like an `oxc` parse error does — never to
/// "no violations".
pub(crate) fn check(
    file: &str,
    source: &str,
    model: &crate::build::stage::program::FileModel<'_>,
) -> Vec<Diagnostic> {
    if super::super::is_third_party_path(file) {
        return Vec::new();
    }
    // The six early rules' spellings are the loader's own: `@Sendable function`, `@Entry` on a
    // function, a `@Sendable type` alias — TypeScript's grammar rejects a decorator there, so the
    // `oxc` arm never reaches its tree for such a file and answers from `text_only_diagnostics`.
    // This arm's grammar *does* model them, so it must take the same path for the same files:
    // measured over the corpus, the predicate below is true for exactly the 12 files the `oxc`
    // arm rejects (and false for every file it parses).
    if loader_syntax_unparsable(source) {
        return super::super::text_only_diagnostics(file, source);
    }
    // Two views, tried in order — the same pair the `oxc` arm parses. The first keeps every
    // body, so an annotation written inside one is still judged; the second blanks them all.
    let mut view = super::super::parser_view(source);
    let mut tree = typed_tree(&view);
    if tree.is_none() {
        view = super::super::parser_view_without_bodies(source);
        tree = typed_tree(&view);
    }
    let Some(tree) = tree else {
        return super::super::text_only_diagnostics(file, source);
    };
    let facts = Facts::collect(source, &view, &tree);
    drop(tree);

    let mut checker = match super::super::new_checker_from_tree(file, source, model, &view) {
        Some(checker) => checker,
        None => return super::super::text_only_diagnostics(file, source),
    };
    let known = known_components();
    let mut unknown_extends: Vec<String> = Vec::new();
    let ui_facts: Option<UiFile> = if checker.lints {
        ui_typed::collect(source)
    } else {
        None
    };
    if checker.lints {
        let masked = super::super::prepare_ui_style_tables(
            &mut checker,
            source,
            &known,
            &mut unknown_extends,
        );
        component_parameter_rules(&mut checker, source, &facts, &masked);
        initialiser_rules(&mut checker, source, &facts);
        ui_typed::body_text(&mut checker, source, &masked.source, ui_facts.as_ref());
        computed_rules(&mut checker, &facts);
        ui_typed::log_message(&mut checker, source, ui_facts.as_ref());
        source_text_rules(&mut checker, file, source, &facts, model);
    }
    // C10's typed runner is the visitor for this arm. The tree answered the tables
    // (`new_checker_from_tree` returned `Some`), so the runner cannot refuse; if it ever does,
    // the text-only path is the same answer an `oxc` parse failure gets.
    if !typed_walk::run(&mut checker, source, &view) {
        return super::super::text_only_diagnostics(file, source);
    }
    checker.scan_call_sites();
    if checker.lints {
        super::super::run_build_body_calls(&mut checker, source);
    }
    if checker.lints {
        declared_names(&mut checker, source, &facts);
    }
    if checker.lints && file.contains("/pages/") {
        let Some(entries) = page_entry_rules(&mut checker, source, &facts) else {
            return checker.out;
        };
        page_struct_member_rules(&mut checker, source, &facts);
        ui_typed::builder_arity_rule(&mut checker, source, ui_facts.as_ref());
        page_external_component_rules(&mut checker, source, &facts);
        page_ui_node_rules(&mut checker, source, &facts);
        ui_typed::ui_node(&mut checker, source, ui_facts.as_ref());
        super::super::check_page_rules(&mut checker, source);
        page_text_rules(&mut checker, source, &facts);
        super::super::run_page_builder_and_extend_rules(
            &mut checker,
            source,
            &None,
            &None,
            known,
            &unknown_extends,
        );
        ui_typed::builder_type_rule(&mut checker, source, ui_facts.as_ref());
        page_static_and_instance_rules(&mut checker, source, &facts);
        if entries != 1 && !source.contains("export ") {
            checker.push_file_level(
                "ERROR",
                "10905402",
                "A page configured in 'main_pages.json or build-profile.json5' must have one and only one '@Entry' decorator.".to_string(),
            );
        }
    }
    super::super::finish_diagnostics(checker, source, &view, model, true)
}

/// Parse the masked view with the typed grammar: `None` when the tree is unavailable (a parse
/// error or a non-empty recovery list — an unavailable tree is never "no violations").
fn typed_tree(view: &str) -> Option<SyntaxTree> {
    let tree = SyntaxTree::parse(view).ok()?;
    if !tree.errors().is_empty() {
        return None;
    }
    Some(tree)
}

/// Is this file written with the loader spellings `oxc`'s grammar rejects?
///
/// The `oxc` arm answers exactly these files through `text_only_diagnostics` (its two views
/// both fail to parse). The predicate is the *typed* reading of the same fact, not a text guess:
///
/// * a `@Sendable` finding from `typed_base`'s six rules — `@Sendable` on a function or a type
///   alias is invalid TypeScript, and those four rules exist for exactly that spelling;
/// * `@Entry` on a declaration `oxc` cannot decorate: a function / interface / type alias /
///   variable (`@Entry class` *is* valid TypeScript and the checker's own page rule answers it,
///   so a class-shaped `@Entry` must not divert).
///
/// `ui_build_with_return` is deliberately not a trigger: `build(): Number` parses on both bases,
/// and the checker's own rule answers it on the main path.
fn loader_syntax_unparsable(source: &str) -> bool {
    let Some(rules) = super::super::typed_base::early_rules_from_tree(source) else {
        return false;
    };
    if !rules.sendable_only_decorator.is_empty()
        || !rules.sendable_function_assignment.is_empty()
        || !rules.sendable_function_capture.is_empty()
        || !rules.sendable_function_property.is_empty()
    {
        return true;
    }
    if rules.entry_on_non_struct.is_empty() {
        return false;
    }
    let Ok(tree) = SyntaxTree::parse(source) else {
        return false;
    };
    let decorations = crate::syntax::query::decorators::Decorations::of(&tree);
    let kinds: Vec<Option<ItemKind>> = decorations
        .named("Entry")
        .map(|decoration| decoration.anchor().declaration_kind())
        .collect();
    kinds.iter().any(|kind| {
        matches!(
            kind,
            Some(ItemKind::Function)
                | Some(ItemKind::ArktsFunction)
                | Some(ItemKind::Interface)
                | Some(ItemKind::TypeAlias)
                | Some(ItemKind::LexicalDeclaration)
                | Some(ItemKind::VariableDeclaration)
        )
    })
}

/// Every declaration of one file, read off the typed view once, plus the two texts the `oxc`
/// helpers read: `view` (the parsed, masked text) and `source` (the file's own bytes, for the
/// judgements the `oxc` arm made on the original text).
pub(crate) struct Facts<'a> {
    source: &'a str,
    view: &'a str,
    items: Vec<Item>,
}

impl<'a> Facts<'a> {
    fn collect(source: &'a str, view: &'a str, tree: &SyntaxTree) -> Facts<'a> {
        struct Collect {
            items: Vec<Item>,
        }
        impl crate::syntax::query::walk::WalkVisitor for Collect {
            fn enter(
                &mut self,
                node: &crate::syntax::query::walk::WalkNode,
                _stack: &crate::syntax::query::walk::WalkStack<'_>,
            ) {
                use crate::syntax::query::walk::WalkClass;
                if node.class() == WalkClass::Declaration {
                    if let Some(item) = node.item() {
                        self.items.push(item);
                    }
                }
            }
        }
        let mut collect = Collect { items: Vec::new() };
        crate::syntax::query::walk::walk(tree, &mut collect);
        Facts {
            source,
            view,
            items: collect.items,
        }
    }

    /// `class` / `component` / `struct` declarations. The `oxc` view rewrites `struct` to
    /// `class `, so in a view tree the `struct` spellings arrive as `ItemKind::Class`; the
    /// `Component` / `Struct` arms stay for a tree parsed from the original text.
    fn class_items(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|item| {
            matches!(
                item.kind(),
                ItemKind::Class | ItemKind::Component | ItemKind::Struct
            )
        })
    }

    /// A declaration's decorators, the `export` wrapper's included (`Item::decorators` walks the
    /// wrapper only when the item *is* the wrapper, so an inner class asks its parent).
    fn decorators_of(&self, item: &Item) -> Vec<Decorator> {
        let mut out: Vec<Decorator> = item.decorators().collect();
        // The decorator of `@Entry export struct S` sits on the `export` statement, one or more
        // nodes above the declaration (`export` wraps a `DECLARATION` node, which wraps the
        // class), so climb until a wrapper is found.
        let mut cursor = item.raw_node().parent();
        while let Some(parent) = cursor {
            let wrapper = crate::syntax::ast::Item::new(parent.clone());
            if matches!(
                wrapper.kind(),
                ItemKind::Export | ItemKind::AmbientDeclaration
            ) {
                for decorator in wrapper.decorators() {
                    if !out.iter().any(|seen| seen.start() == decorator.start()) {
                        out.push(decorator);
                    }
                }
                break;
            }
            cursor = parent.parent();
        }
        out.sort_by_key(|decorator| decorator.start());
        out
    }

    /// The bare names of a declaration's decorators (`@X` / `@X(…)` → `X`; a dotted spelling is
    /// dropped, which is what `helper::decorator_identifier` did).
    fn decorator_names(&self, item: &Item) -> Vec<String> {
        self.decorators_of(item)
            .into_iter()
            .filter_map(|decorator| decorator.name())
            .filter(|name| !name.contains('.'))
            .collect()
    }

    fn decorated(&self, item: &Item, wanted: &str) -> bool {
        self.decorator_names(item).iter().any(|name| name == wanted)
    }

    /// The declaration node, looking through `export` / `declare` — kind, name, members.
    fn declaration_of(item: &Item) -> Item {
        item.declaration().unwrap_or_else(|| item.clone())
    }

    /// The name token's byte range. The keyword is found by text (the facade answers the name
    /// but not its span), which is the same spelling the reference anchors on.
    fn name_span(&self, item: &Item) -> Option<(usize, usize)> {
        let declaration = Self::declaration_of(item);
        let name = declaration.name()?;
        let (span_start, span_end) = declaration.span();
        let text = self.view.get(span_start..span_end)?;
        let keyword = match declaration.kind() {
            ItemKind::Class | ItemKind::Component | ItemKind::Struct => "class",
            ItemKind::Interface => "interface",
            ItemKind::TypeAlias => "type",
            ItemKind::Enum => "enum",
            ItemKind::Function | ItemKind::ArktsFunction => "function",
            _ => return None,
        };
        let at = find_word(text, keyword)?;
        let bytes = text.as_bytes();
        let mut cursor = at + keyword.len();
        while cursor < bytes.len()
            && !(bytes[cursor].is_ascii_alphanumeric()
                || bytes[cursor] == b'_'
                || bytes[cursor] == b'$')
        {
            cursor += 1;
        }
        if !text[cursor..].starts_with(&name) {
            cursor += text[cursor..].find(&name)?;
        }
        Some((span_start + cursor, span_start + cursor + name.len()))
    }

    /// `declared_as_struct` on the original text: the keyword in front of the name is
    /// `struct`. The view rewrote those six bytes to `class `, so the answer must come from the
    /// source, exactly as the `oxc` helpers asked it.
    fn is_struct(&self, item: &Item) -> bool {
        match self.name_span(item) {
            Some((start, _)) => super::super::declared_as_struct(self.source, start),
            None => false,
        }
    }

    /// The class-body members of one declaration.
    fn members(&self, item: &Item) -> Vec<crate::syntax::ast::Member> {
        Self::declaration_of(item).members().collect()
    }

    /// `class`-like declarations with a name: `(item, name, name span)`.
    fn named_classes(&self) -> impl Iterator<Item = (&Item, String, (usize, usize))> {
        self.class_items().filter_map(move |item| {
            let name = item.name()?;
            let span = self.name_span(item)?;
            Some((item, name, span))
        })
    }
}

/// Find `word` in `text` as a whole word (`myclass` does not answer `class`).
fn find_word(text: &str, word: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut from = 0usize;
    while let Some(offset) = text[from..].find(word) {
        let at = from + offset;
        let before = at
            .checked_sub(1)
            .and_then(|index| bytes.get(index).copied());
        let after = bytes.get(at + word.len()).copied();
        let boundary = |byte: Option<u8>| {
            !byte.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
        };
        if boundary(before) && boundary(after) {
            return Some(at);
        }
        from = at + word.len();
    }
    None
}

/// The keyword in front of a name, read backwards out of the original source (the class /
/// struct / interface / type-alias declaration starts at it) — `declaration_keyword`'s rule,
/// extended to the four declaration families this module anchors on.
fn keyword_before(source: &str, name_start: usize, keywords: &[&str]) -> Option<(usize, String)> {
    let head = source.get(..name_start)?.trim_end();
    for keyword in keywords {
        let Some(start) = head.len().checked_sub(keyword.len()) else {
            continue;
        };
        if !head.ends_with(keyword) {
            continue;
        }
        if head[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$')
        {
            continue;
        }
        return Some((start, keyword.to_string()));
    }
    None
}

// ---------------------------------------------------------------------------------------
// The helpers the main entry called on `&Program`. One per `oxc` function, in the order the
// orchestration below runs them.

/// `helpers::ast_walk::structure_counts`: `(@Entry`-decorated classes, `@Component`-decorated
/// classes). The `oxc` predicate accepts a bare name or a call of a bare name, so a dotted
/// `@ns.Entry` is not counted.
fn structure_counts(facts: &Facts<'_>) -> (usize, usize) {
    let mut entries = 0usize;
    let mut components = 0usize;
    for item in facts.class_items() {
        if facts.decorated(item, "Entry") {
            entries += 1;
        }
        if facts.decorated(item, "Component") {
            components += 1;
        }
    }
    (entries, components)
}

/// `helpers::misc::decl_check::struct_heritage_violations`: a `struct` with `extends` /
/// `implements` (10905212). Anchor: the end of the type-parameter list when there is one, else
/// the end of the name (`heritageClauses.pos` on the reference side).
fn struct_heritage_violations(facts: &Facts<'_>) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (item, name, (_, name_end)) in facts.named_classes() {
        if !facts.is_struct(item) {
            continue;
        }
        let declaration = Facts::declaration_of(item);
        if declaration.super_class().is_none() && declaration.implements().is_empty() {
            continue;
        }
        let parameters_end = type_parameters_end(facts.source, &declaration);
        found.push((parameters_end.unwrap_or(name_end), name));
    }
    found
}

/// The end of a declaration's `<…>` list, when it writes one: the byte after the `>` that
/// closes the list, which is what `oxc`'s `type_parameters.span.end` answers. The list's own
/// node is found textually (the facade answers its parameters, not its range), closing on angle
/// depth so `T extends Map<K, V>` ends at the list's `>`, not at `V>`.
fn type_parameters_end(source: &str, item: &Item) -> Option<usize> {
    let parameters: Vec<crate::syntax::ast::TypeParameter> = item.type_parameters().collect();
    let first = parameters.first()?.span();
    let head = source.get(..first.0)?.trim_end();
    if !head.ends_with('<') {
        return None;
    }
    let open = head.len() - 1;
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    for (index, byte) in bytes.iter().enumerate().skip(open) {
        match byte {
            b'<' => depth += 1,
            b'>' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// `helpers::misc::arkui_ast::static_local_builder_violations`: `@LocalBuilder` on a `static`
/// method of a `struct` (10905104), anchored at the decorator's `@`.
fn static_local_builder_violations(facts: &Facts<'_>) -> Vec<usize> {
    let mut found = Vec::new();
    for item in facts.class_items() {
        if !facts.is_struct(item) {
            continue;
        }
        for member in facts.members(item) {
            if member.class_element_kind() != ClassElementKind::Method || !member.is_static() {
                continue;
            }
            let decorators: Vec<Decorator> = member.decorators().collect();
            let local_builder = decorators
                .iter()
                .any(|decorator| decorator.name().as_deref() == Some("LocalBuilder"));
            if !local_builder {
                continue;
            }
            if let Some(first) = decorators.first() {
                found.push(first.start());
            }
        }
    }
    found
}

/// `helpers::misc::decl_check::observed_heritage_violations`: `@Observed` ↔ `@ObservedV2`
/// inheritance, both directions (10905224 / 10905225), anchored at the subclass's first
/// decorator.
fn observed_heritage_violations(facts: &Facts<'_>) -> Vec<(usize, &'static str, String)> {
    struct ClassFact {
        at: usize,
        name: String,
        parent: Option<String>,
        is_v2: bool,
    }
    let mut classes: Vec<ClassFact> = Vec::new();
    for (item, name, _) in facts.named_classes() {
        let decorators = facts.decorators_of(item);
        let observed = decorators
            .iter()
            .find_map(|decorator| match decorator.name().as_deref() {
                Some("Observed") => Some(false),
                Some("ObservedV2") => Some(true),
                _ => None,
            });
        let Some(is_v2) = observed else {
            continue;
        };
        let declaration = Facts::declaration_of(item);
        let parent = declaration.super_class().and_then(|super_class| {
            let text = super_class.text();
            match super_class.kind() {
                crate::syntax::ast::SuperClassKind::Identifier => super_class.identifier(),
                crate::syntax::ast::SuperClassKind::Qualified => text
                    .split('.')
                    .next_back()
                    .map(|last| last.split('<').next().unwrap_or(last).to_string()),
                _ => None,
            }
        });
        let at = decorators
            .first()
            .map_or_else(|| item.span().0, |decorator| decorator.start());
        classes.push(ClassFact {
            at,
            name,
            parent,
            is_v2,
        });
    }
    let v2: HashSet<&str> = classes
        .iter()
        .filter(|class| class.is_v2)
        .map(|class| class.name.as_str())
        .collect();
    let v1: HashSet<&str> = classes
        .iter()
        .filter(|class| !class.is_v2)
        .map(|class| class.name.as_str())
        .collect();
    let mut found = Vec::new();
    for class in &classes {
        let Some(parent) = &class.parent else {
            continue;
        };
        if !class.is_v2 && v2.contains(parent.as_str()) {
            found.push((
                class.at,
                "10905224",
                "A class decorated by '@Observed' cannot inherit from a class decorated by '@ObservedV2'."
                    .to_string(),
            ));
        }
        if class.is_v2 && v1.contains(parent.as_str()) {
            found.push((
                class.at,
                "10905225",
                "A class decorated by '@ObservedV2' cannot inherit from a class decorated by '@Observed'."
                    .to_string(),
            ));
        }
    }
    found
}

/// `helpers::misc::decl_check::v2_decorator_on_method_violations`: a V2 member decorator on a
/// non-property member, anchored at the decorator's `@`.
fn v2_decorator_on_method_violations(facts: &Facts<'_>) -> Vec<(usize, String)> {
    const V2_MEMBER: [&str; 6] = ["Local", "Param", "Once", "Event", "Provider", "Consumer"];
    let mut found = Vec::new();
    for item in facts.class_items() {
        for member in facts.members(item) {
            if !matches!(
                member.class_element_kind(),
                ClassElementKind::Method
                    | ClassElementKind::Getter
                    | ClassElementKind::Setter
                    | ClassElementKind::Constructor
            ) {
                continue;
            }
            for decorator in member.decorators() {
                let Some(name) = decorator.name() else {
                    continue;
                };
                if name.contains('.') || !V2_MEMBER.contains(&name.as_str()) {
                    continue;
                }
                found.push((
                    decorator.start(),
                    format!("'@{name}' can only decorate member property."),
                ));
            }
        }
    }
    found
}

/// `helpers::misc::decl_check::v1_property_of_v2_violations`: a V1 state field whose type is a
/// class this file decorates `@ObservedV2` (10905348), anchored one byte past the decorator's
/// `@` (the decorator *name's* first letter).
fn v1_property_of_v2_violations(facts: &Facts<'_>) -> Vec<(usize, String)> {
    const V1: [&str; 4] = ["State", "Prop", "Link", "Provide"];
    let observed: HashSet<String> = facts
        .named_classes()
        .filter(|(item, _, _)| facts.decorated(item, "ObservedV2"))
        .map(|(_, name, _)| name)
        .collect();
    if observed.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for item in facts.class_items() {
        for member in facts.members(item) {
            if member.class_element_kind() != ClassElementKind::Field {
                continue;
            }
            let Some(annotation) = member.type_annotation() else {
                continue;
            };
            let Some(type_name) = reference_type_name(&annotation) else {
                continue;
            };
            if !observed.contains(&type_name) {
                continue;
            }
            for decorator in member.decorators() {
                let Some(name) = decorator.name() else {
                    continue;
                };
                if name.contains('.') || !V1.contains(&name.as_str()) {
                    continue;
                }
                found.push((
                    decorator.start() + 1,
                    format!(
                        "The type of the '@{name}' property can not be a class decorated with '@ObservedV2'."
                    ),
                ));
            }
        }
    }
    found
}

/// A type reference's own name: `Helper::reference_type_name` (an unqualified
/// `TSInterfaceDeclaration` / `TSTypeReference` name, dotted spellings excluded).
fn reference_type_name(ty: &Ty) -> Option<String> {
    match ty.form() {
        TyForm::Identifier => ty.name(),
        _ => None,
    }
}

/// `helpers::misc::arkui_ast::track_trace_violations`: `@Computed` / `@Track` / `@Trace` in the
/// wrong kind of class (10905343 / 10905344 / 10905345), anchored one byte past the `@`.
fn track_trace_violations(facts: &Facts<'_>) -> Vec<(usize, &'static str, String)> {
    let mut found = Vec::new();
    for item in facts.class_items() {
        let is_struct = facts.is_struct(item);
        let is_v2 = facts.decorated(item, "ObservedV2");
        for member in facts.members(item) {
            if !matches!(
                member.class_element_kind(),
                ClassElementKind::Field
                    | ClassElementKind::Method
                    | ClassElementKind::Getter
                    | ClassElementKind::Setter
                    | ClassElementKind::Constructor
            ) {
                continue;
            }
            for decorator in member.decorators() {
                let Some(name) = decorator.name() else {
                    continue;
                };
                if name.contains('.') {
                    continue;
                }
                let at = decorator.start() + 1;
                match name.as_str() {
                    "Computed" => {
                        if !is_struct && !is_v2 {
                            found.push((
                                at,
                                "10905343",
                                "The '@Computed' can decorate only member 'method' within a 'class' decorated with '@ObservedV2'."
                                    .to_string(),
                            ));
                        }
                    }
                    "Track" => {
                        if is_struct {
                            found.push((
                                at,
                                "10905345",
                                "The '@Track' decorator can decorate only member variables of a class."
                                    .to_string(),
                            ));
                        } else if is_v2 {
                            found.push((
                                at,
                                "10905344",
                                "'@Track' cannot be used with classes decorated by '@ObservedV2.' Use the '@Trace' decorator instead."
                                    .to_string(),
                            ));
                        }
                    }
                    "Trace" => {
                        if is_struct {
                            found.push((
                                at,
                                "10905345",
                                "The '@Trace' decorator can decorate only member variables of a class."
                                    .to_string(),
                            ));
                        } else if !is_v2 {
                            found.push((
                                at,
                                "10905343",
                                "The '@Trace' can decorate only member 'variables' within a 'class' decorated with '@ObservedV2'."
                                    .to_string(),
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    found
}

/// `helpers::misc::other::computed_on_field_violations`: `@Computed` on anything that is not a
/// getter (10905116, plus the two decorator-signature lines), anchored at the `@`.
fn computed_on_field_violations(facts: &Facts<'_>) -> Vec<usize> {
    let mut found = Vec::new();
    for item in facts.class_items() {
        for member in facts.members(item) {
            if !matches!(
                member.class_element_kind(),
                ClassElementKind::Field
                    | ClassElementKind::Method
                    | ClassElementKind::Getter
                    | ClassElementKind::Setter
                    | ClassElementKind::Constructor
            ) {
                continue;
            }
            if member.class_element_kind() == ClassElementKind::Getter {
                continue;
            }
            for decorator in member.decorators() {
                if decorator.name().as_deref() == Some("Computed") {
                    found.push(decorator.start());
                }
            }
        }
    }
    found
}

/// `helpers::misc::other::computed_setter_violations`: a `set` of the same name as a
/// `@Computed` getter of the same class (10905130), anchored at the `set` keyword.
fn computed_setter_violations(facts: &Facts<'_>) -> Vec<usize> {
    let mut found = Vec::new();
    for item in facts.class_items() {
        let members = facts.members(item);
        let computed: Vec<String> = members
            .iter()
            .filter_map(|member| {
                if member.class_element_kind() != ClassElementKind::Getter {
                    return None;
                }
                if !member
                    .decorators()
                    .any(|decorator| decorator.name().as_deref() == Some("Computed"))
                {
                    return None;
                }
                if member.is_computed() {
                    return None;
                }
                member.name()
            })
            .collect();
        if computed.is_empty() {
            continue;
        }
        for member in &members {
            if member.class_element_kind() != ClassElementKind::Setter {
                continue;
            }
            let Some(name) = member.name() else {
                continue;
            };
            if member.is_computed() {
                continue;
            }
            if computed.iter().any(|computed| computed == &name) {
                found.push(member.span().0);
            }
        }
    }
    found
}

/// `helpers::misc::arkui_ast::declaration_decorator_violations`: `@ComponentV2` next to a V1
/// component decorator (10905229), a struct named like a built-in attribute (10905228), and
/// `@Observed` together with `@ObservedV2` (10905226).
fn declaration_decorator_violations(facts: &Facts<'_>) -> Vec<(usize, &'static str, String)> {
    const COMPONENT_ONLY: [&str; 3] = ["Component", "Reusable", "CustomDialog"];
    let local_styles: HashSet<String> =
        if super::super::mask_literals(facts.source).contains("@Styles") {
            crate::build::stage::process_ui_syntax::mask_builder_decorators(facts.source)
                .styles
                .into_iter()
                .map(|style| style.name)
                .collect()
        } else {
            HashSet::new()
        };
    let attributes = known_attributes();
    let systemapi = systemapi_attributes();
    let mut found = Vec::new();
    for (item, name, (name_start, _)) in facts.named_classes() {
        let Some((keyword_start, keyword)) =
            keyword_before(facts.source, name_start, &["struct", "class"])
        else {
            continue;
        };
        let names = facts.decorator_names(item);
        if keyword == "struct" {
            let anchor = keyword_start + "struct".len();
            if (attributes.contains(&name) || local_styles.contains(&name))
                && !systemapi.contains(&name)
            {
                found.push((
                    anchor,
                    "10905228",
                    format!(
                        "The struct '{name}' cannot have the same name as the built-in attribute '{name}'."
                    ),
                ));
            }
            if names.iter().any(|decorator| decorator == "ComponentV2")
                && COMPONENT_ONLY
                    .iter()
                    .any(|v1| names.iter().any(|decorator| decorator == v1))
            {
                found.push((
                    anchor,
                    "10905229",
                    format!(
                        "The struct '{name}' can not be decorated with '@ComponentV2' and '@Component', '@Reusable', '@CustomDialog' at the same time."
                    ),
                ));
            }
        } else if names.iter().any(|decorator| decorator == "Observed")
            && names.iter().any(|decorator| decorator == "ObservedV2")
        {
            let anchor = facts
                .decorators_of(item)
                .first()
                .map_or(keyword_start, |decorator| decorator.start());
            found.push((
                anchor,
                "10905226",
                "A class can not be decorated by '@Observed' and '@ObservedV2' at the same time."
                    .to_string(),
            ));
        }
    }
    found
}

/// `helpers::misc::arkui_ast::member_multi_decorator_violations`, step by step: the twelve
/// codes a member's decorator stack can raise. The judgement half is copied verbatim from
/// `Collect::judge`; only the input collection differs (facade members instead of `oxc`
/// `PropertyDefinition`s).
fn member_multi_decorator_violations(
    facts: &Facts<'_>,
) -> Vec<(usize, &'static str, &'static str, String)> {
    let mut found: Vec<(usize, &'static str, &'static str, String)> = Vec::new();
    for item in facts.class_items() {
        let struct_name = if facts.is_struct(item) {
            item.name().unwrap_or_default()
        } else {
            String::new()
        };
        let in_component_v2 = facts.decorated(item, "ComponentV2");
        let is_entry = facts.decorated(item, "Entry");
        for member in facts.members(item) {
            if member.class_element_kind() != ClassElementKind::Field {
                continue;
            }
            let decorators: Vec<(usize, String, bool)> = member
                .decorators()
                .filter_map(|decorator| {
                    let name = decorator.name()?;
                    let dotted = name.contains('.');
                    Some((decorator.start(), name, dotted))
                })
                .collect();
            if decorators.is_empty() {
                continue;
            }
            // Member anchor: the first non-whitespace byte after the last decorator; a member
            // written on the next line is not judged (the line scan this replaced could not see
            // it). Same bytes, same skip.
            let bytes = facts.source.as_bytes();
            let mut cursor = {
                let spans: Vec<(usize, usize)> = member
                    .decorators()
                    .map(|decorator| decorator.span())
                    .collect();
                spans.last().map_or(member.span().0, |span| span.1)
            };
            let mut crossed_line = false;
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                if bytes[cursor] == b'\n' {
                    crossed_line = true;
                }
                cursor += 1;
            }
            if crossed_line {
                continue;
            }
            if member.is_computed() {
                continue;
            }
            let Some(property) = member.name() else {
                continue;
            };
            let names: Vec<String> = decorators
                .iter()
                .filter(|(_, _, dotted)| !dotted)
                .map(|(_, name, _)| name.clone())
                .collect();
            let at = cursor;
            let first_decorator = decorators[0].0;
            let has_type = member.type_annotation().is_some();
            let has_initializer = member.initializer().is_some();
            let optional = member.is_optional();
            judge_multi_decorator(
                &mut found,
                &names,
                &decorators,
                &property,
                &struct_name,
                in_component_v2,
                is_entry,
                at,
                first_decorator,
                has_type,
                has_initializer,
                optional,
            );
        }
    }
    found
}

/// The judgement half of `member_multi_decorator_violations`, copied from `Collect::judge`.
#[allow(clippy::too_many_arguments)]
fn judge_multi_decorator(
    found: &mut Vec<(usize, &'static str, &'static str, String)>,
    names: &[String],
    decorators: &[(usize, String, bool)],
    property: &str,
    struct_name: &str,
    in_component_v2: bool,
    is_entry: bool,
    at: usize,
    first_decorator: usize,
    has_type: bool,
    has_initializer: bool,
    optional: bool,
) {
    const STATE: [&str; 10] = [
        "State",
        "Prop",
        "Link",
        "Provide",
        "Consume",
        "ObjectLink",
        "StorageLink",
        "StorageProp",
        "LocalStorageLink",
        "LocalStorageProp",
    ];
    const V1_FOR_TYPE: [&str; 10] = STATE;
    const INNER_MEMBER: [&str; 14] = [
        "@State",
        "@Prop",
        "@Link",
        "@StorageProp",
        "@StorageLink",
        "@Provide",
        "@Consume",
        "@ObjectLink",
        "@Watch",
        "@BuilderParam",
        "@LocalStorageLink",
        "@LocalStorageProp",
        "@Require",
        "@Env",
    ];
    const V2_MEMBER: [&str; 9] = [
        "Param", "Local", "Once", "Event", "Provider", "Consumer", "Monitor", "Computed", "Require",
    ];
    let states: Vec<&String> = names
        .iter()
        .filter(|name| STATE.contains(&name.as_str()))
        .collect();
    if names.len() == 1 && names[0] == "Watch" {
        found.push((
            at,
            "ERROR",
            "10905310",
            format!("Regular variable '{property}' can not be decorated with '@Watch'."),
        ));
    }
    if names
        .iter()
        .any(|name| V1_FOR_TYPE.contains(&name.as_str()))
        && !has_type
    {
        found.push((
            at,
            "ERROR",
            "10905305",
            format!("The property '{property}' must specify a type."),
        ));
    }
    let custom_count = decorators
        .iter()
        .filter(|(_, name, dotted)| *dotted || !INNER_MEMBER.contains(&format!("@{name}").as_str()))
        .count();
    let inner_state = decorators
        .iter()
        .find(|(_, name, dotted)| !dotted && STATE.contains(&name.as_str()));
    if let Some((anchor, inner, _)) = inner_state {
        if custom_count > 0 && has_type {
            found.push((
                *anchor,
                "ERROR",
                "10905312",
                format!(
                    "The inner decorator '@{inner}' cannot be used together with custom decorator."
                ),
            ));
        }
    }
    if custom_count > 0
        && custom_count == decorators.len()
        && !in_component_v2
        && !struct_name.is_empty()
        && has_type
        && !optional
        && !has_initializer
    {
        found.push((
            at,
            "ERROR",
            "10605999",
            format!(
                "Property '{property}' has no initializer and is not definitely assigned in the constructor."
            ),
        ));
    }
    let v2_typed_elsewhere = names.iter().any(|name| V2_MEMBER.contains(&name.as_str()));
    let state_typed_elsewhere = names.iter().any(|name| STATE.contains(&name.as_str()));
    if custom_count > 0 && !in_component_v2 && !struct_name.is_empty() && !has_type {
        if !has_initializer && !v2_typed_elsewhere {
            found.push((
                first_decorator,
                "ERROR",
                "10605008",
                "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                    .to_string(),
            ));
        }
        if !v2_typed_elsewhere && !state_typed_elsewhere {
            found.push((
                at,
                "ERROR",
                "10905305",
                format!("The property '{property}' must specify a type."),
            ));
        }
    }
    if in_component_v2
        && names.iter().any(|name| name == "Require")
        && !names
            .iter()
            .any(|name| name == "Param" || name == "BuilderParam")
    {
        found.push((
            first_decorator,
            "ERROR",
            "10905325",
            "In a struct decorated with '@ComponentV2', '@Require' can only be used with '@Param' and '@BuilderParam'."
                .to_string(),
        ));
    }
    if names.iter().any(|name| name == "Param")
        && !has_initializer
        && !names.iter().any(|name| name == "Require")
    {
        found.push((
            first_decorator,
            "ERROR",
            "10905327",
            "When a variable decorated with '@Param' is not assigned a default value, it must also be decorated with '@Require'."
                .to_string(),
        ));
    }
    if names.iter().any(|name| V2_MEMBER.contains(&name.as_str())) && !has_type {
        found.push((
            first_decorator,
            "ERROR",
            "10605008",
            "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)".to_string(),
        ));
        found.push((
            at,
            "ERROR",
            "10905328",
            format!("The property '{property}' must specify a type."),
        ));
    }
    if names.iter().any(|name| name == "Once") && !names.iter().any(|name| name == "Param") {
        found.push((
            first_decorator,
            "ERROR",
            "10905326",
            "When a variable decorated with '@Once', it must also be decorated with '@Param'."
                .to_string(),
        ));
    }
    if states.len() > 1 {
        found.push((
            at,
            "ERROR",
            "10905302",
            format!("The property '{property}' cannot have multiple state management decorators."),
        ));
    }
    if states.len() > 1
        && is_entry
        && names.iter().any(|name| name == "Prop")
        && !struct_name.is_empty()
    {
        found.push((
            at,
            "WARN",
            "-",
            format!(
                "The '@Entry' component '{struct_name}' cannot have the '@Prop' property '{property}'."
            ),
        ));
    }
}

/// `helpers::misc::decl_check::anonymous_struct_violations`: a nameless `struct` (10905232 /
/// 10905238 at its first decorator, 10905337 at each `@Entry` / `@Component` name).
fn anonymous_struct_violations(facts: &Facts<'_>) -> Vec<(usize, &'static str, String)> {
    let mut found = Vec::new();
    for item in facts.class_items() {
        if item.name().is_some() {
            continue;
        }
        let Some((keyword_start, keyword)) = class_keyword(facts, item) else {
            continue;
        };
        if keyword != "struct" {
            continue;
        }
        let decorators = facts.decorators_of(item);
        let anchor = decorators
            .first()
            .map_or(keyword_start, |decorator| decorator.start());
        found.push((anchor, "10905232", "A struct must have a name.".to_string()));
        found.push((
            anchor,
            "10905238",
            "A struct declaration without the 'default' modifier must have a name.".to_string(),
        ));
        for decorator in &decorators {
            let Some(name) = decorator.name() else {
                continue;
            };
            if name != "Entry" && name != "Component" {
                continue;
            }
            found.push((
                decorator.start() + 1,
                "10905337",
                format!("The '@{name}' decorator can only be used with 'struct'."),
            ));
        }
    }
    found
}

/// The declaration keyword of a class item, read off the source (`struct` in the original text
/// is `class` in the view — the offset is the same, so the source decides the spelling).
fn class_keyword(facts: &Facts<'_>, item: &Item) -> Option<(usize, String)> {
    if let Some((name_start, _)) = facts.name_span(item) {
        return keyword_before(facts.source, name_start, &["struct", "class"]);
    }
    // A nameless struct / class expression: the keyword is the first `class` word of the view
    // text (the view spells a struct's `struct` as `class `), and the original source at that
    // offset says which of the two it was.
    let (span_start, span_end) = item.span();
    let text = facts.view.get(span_start..span_end)?;
    let at = find_word(text, "class")?;
    let start = span_start + at;
    let keyword = if facts
        .source
        .get(start..)
        .is_some_and(|tail| tail.starts_with("struct"))
    {
        "struct"
    } else {
        "class"
    };
    Some((start, keyword.to_string()))
}

/// `helpers::misc::decl_check::declared_type_names`: every named class / interface / type
/// alias with `(name start, name, is_class)`.
fn declared_type_names(facts: &Facts<'_>) -> Vec<(usize, String, bool)> {
    let mut found = Vec::new();
    for (_, name, (start, _)) in facts.named_classes() {
        found.push((start, name, true));
    }
    for item in facts.items.iter() {
        if item.kind() != ItemKind::Interface && item.kind() != ItemKind::TypeAlias {
            continue;
        }
        let Some(name) = item.name() else {
            continue;
        };
        let Some((start, _)) = facts.name_span(item) else {
            continue;
        };
        found.push((start, name, false));
    }
    found
}

/// `helpers::misc::decl_check::component_name_collisions`: an interface / type alias whose
/// name the ArkUI components already use, anchored at the name.
fn component_name_collisions(facts: &Facts<'_>, known: &HashSet<String>) -> Vec<usize> {
    let mut found = Vec::new();
    for item in facts.items.iter() {
        if item.kind() != ItemKind::Interface && item.kind() != ItemKind::TypeAlias {
            continue;
        }
        let Some(name) = item.name() else {
            continue;
        };
        if !known.contains(&name) {
            continue;
        }
        if let Some((start, _)) = facts.name_span(item) {
            found.push(start);
        }
    }
    found
}

/// `helpers::decl::struct_field_types`: a struct field whose annotation spells a primitive
/// (`number` / `string` / `boolean`), keyed by struct name.
fn struct_field_types(facts: &Facts<'_>) -> HashMap<String, HashMap<String, String>> {
    let mut found: HashMap<String, HashMap<String, String>> = HashMap::new();
    for item in facts.class_items() {
        if !facts.is_struct(item) {
            continue;
        }
        let Some(name) = item.name() else {
            continue;
        };
        let mut fields = HashMap::new();
        for member in facts.members(item) {
            if member.class_element_kind() != ClassElementKind::Field || member.is_computed() {
                continue;
            }
            let Some(field) = member.name() else {
                continue;
            };
            let Some(annotation) = member.type_annotation() else {
                continue;
            };
            if annotation.form() != TyForm::Predefined {
                continue;
            }
            let Some(spelling) = annotation.name() else {
                continue;
            };
            let spelling = match spelling.as_str() {
                "number" => "number",
                "string" => "string",
                "boolean" => "boolean",
                _ => continue,
            };
            fields.insert(field, spelling.to_string());
        }
        if !fields.is_empty() {
            found.insert(name, fields);
        }
    }
    found
}

/// `helpers::decl::struct_object_field_types`: a struct field declared with a named type
/// (`box: Shape`), keyed by struct name.
fn struct_object_field_types(facts: &Facts<'_>) -> HashMap<String, HashMap<String, String>> {
    let mut found: HashMap<String, HashMap<String, String>> = HashMap::new();
    for item in facts.class_items() {
        if !facts.is_struct(item) {
            continue;
        }
        let Some(name) = item.name() else {
            continue;
        };
        let mut fields = HashMap::new();
        for member in facts.members(item) {
            if member.class_element_kind() != ClassElementKind::Field || member.is_computed() {
                continue;
            }
            let Some(field) = member.name() else {
                continue;
            };
            let Some(annotation) = member.type_annotation() else {
                continue;
            };
            let Some(base) = reference_type_name(&annotation) else {
                continue;
            };
            fields.insert(field, base);
        }
        if !fields.is_empty() {
            found.insert(name, fields);
        }
    }
    found
}

/// `helpers::ast_walk::class_method_names`: class name → method names (methods, getters,
/// setters and constructors; a field is not a method).
fn class_method_names(facts: &Facts<'_>) -> HashMap<String, HashSet<String>> {
    let mut found: HashMap<String, HashSet<String>> = HashMap::new();
    for item in facts.class_items() {
        let Some(name) = item.name() else {
            continue;
        };
        let set = found.entry(name).or_default();
        for member in facts.members(item) {
            if !matches!(
                member.class_element_kind(),
                ClassElementKind::Method
                    | ClassElementKind::Getter
                    | ClassElementKind::Setter
                    | ClassElementKind::Constructor
            ) || member.is_computed()
            {
                continue;
            }
            if let Some(member_name) = member.name() {
                set.insert(member_name);
            }
        }
    }
    found
}

/// `helpers::ast_walk::declaration_merges`: a name declared twice (class / interface / type
/// alias), anchored at each declaration's start.
fn declaration_merges(facts: &Facts<'_>) -> Vec<(String, usize)> {
    let mut declared: HashMap<String, Vec<usize>> = HashMap::new();
    for (item, name, _) in facts.named_classes() {
        let Some((start, _)) = class_keyword(facts, item) else {
            continue;
        };
        declared.entry(name).or_default().push(start);
    }
    for item in facts.items.iter() {
        if item.kind() != ItemKind::Interface && item.kind() != ItemKind::TypeAlias {
            continue;
        }
        let Some(name) = item.name() else {
            continue;
        };
        let Some((start, _)) = keyword_before(
            facts.source,
            facts.name_span(item).map_or(0, |span| span.0),
            &["interface", "type"],
        ) else {
            continue;
        };
        declared.entry(name).or_default().push(start);
    }
    let mut found = Vec::new();
    for (name, declarations) in declared {
        if declarations.len() > 1 {
            for at in declarations {
                found.push((name.clone(), at));
            }
        }
    }
    found.sort_unstable_by_key(|(_, at)| *at);
    found
}

/// `helpers::misc::decl_check::export_assignment_violations`: `export = X` (10605126 +
/// 10505001, both at the statement start).
fn export_assignment_violations(facts: &Facts<'_>) -> Vec<(usize, &'static str, &'static str)> {
    let mut found = Vec::new();
    for item in facts.items.iter() {
        if item.kind() != ItemKind::Export {
            continue;
        }
        if item.export_assignment().is_none() {
            continue;
        }
        let start = item.span().0;
        found.push((
            start,
            "10605126",
            "\"export = ...\" assignment is not supported (arkts-no-export-assignment)",
        ));
        found.push((
            start,
            "10505001",
            "Export assignment cannot be used when targeting ECMAScript modules. Consider using 'export default' or another module format instead.",
        ));
    }
    found
}

/// `helpers::ast_walk::undecorated_structs`: a struct with none of `@Component`,
/// `@ComponentV2`, `@CustomDialog` (10905233 at the `struct` keyword, or a `WARN` one byte
/// before the name when it carries `@Entry`).
fn undecorated_structs(facts: &Facts<'_>) -> Vec<(usize, String, bool)> {
    let mut found = Vec::new();
    for (item, name, (name_start, _)) in facts.named_classes() {
        if !facts.is_struct(item) {
            continue;
        }
        let component = facts.decorated(item, "Component")
            || facts.decorated(item, "ComponentV2")
            || facts.decorated(item, "CustomDialog");
        if component {
            continue;
        }
        let Some((keyword_start, _)) = class_keyword(facts, item) else {
            continue;
        };
        let is_entry = facts.decorated(item, "Entry");
        let anchor = if is_entry {
            name_start - 1
        } else {
            keyword_start
        };
        found.push((anchor, name, is_entry));
    }
    found
}

/// `run_page_external_component_rules`' import half: the named import specifiers as
/// `(local, imported)`, which is what the `oxc` visitor collected from
/// `ImportDeclarationSpecifier::ImportSpecifier`.
fn external_component_imports(facts: &Facts<'_>) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for item in facts.items.iter() {
        if item.kind() != ItemKind::Import {
            continue;
        }
        for specifier in item.import_specifiers() {
            let Some(imported) = specifier.imported() else {
                continue;
            };
            let Some(local) = specifier.local() else {
                continue;
            };
            found.push((local, imported));
        }
    }
    found
}

// ---------------------------------------------------------------------------------------
// The main entry's orchestration, one function per helper it used to call with `&Program`.

fn component_parameter_rules(
    checker: &mut Checker<'_>,
    source: &str,
    facts: &Facts<'_>,
    masked: &crate::build::stage::process_ui_syntax::Masked,
) {
    let mut builder_names: HashSet<String> = masked.builders.iter().cloned().collect();
    builder_names.extend(masked.locals.iter().cloned());
    for (at, name) in super::super::builder_param_initialisers(source) {
        if !builder_names.contains(&name) {
            checker.push(
                "ERROR",
                "10905101",
                at,
                "'@BuilderParam' property can only initialized by '@Builder' function or \
                 '@LocalBuilder' method in struct."
                    .to_string(),
            );
        }
    }
    for (at, _) in struct_heritage_violations(facts) {
        checker.push(
            "ERROR",
            "10905212",
            at,
            "Structs are not allowed to inherit from classes or implement interfaces.".to_string(),
        );
    }
    for at in static_local_builder_violations(facts) {
        checker.push(
            "ERROR",
            "10905104",
            at,
            "Static methods in custom components cannot be decorated by '@LocalBuilder'."
                .to_string(),
        );
    }
    for (offset, code, message) in super::super::global_function_decorator_violations(source) {
        checker.push("ERROR", code, offset, message);
    }
    for (at, code, message) in observed_heritage_violations(facts) {
        checker.push("ERROR", code, at, message);
    }
    for at in super::super::resource_format_violations(source) {
        checker.push(
            "ERROR",
            "10905332",
            at,
            "Invalid resource file parameter. Enter a value in the format of 'xxx.yyy.zzz'."
                .to_string(),
        );
    }
}

fn initialiser_rules(checker: &mut Checker<'_>, source: &str, facts: &Facts<'_>) {
    for (at, name, property, decorator, code) in
        super::super::forbidden_initialization_violations(source)
    {
        checker.push(
            "ERROR",
            code,
            at,
            if decorator == "regular" {
                format!(
                    "The 'regular' property '{property}' in the custom component '{name}' cannot be initialized here (forbidden to specify)."
                )
            } else {
                format!(
                    "The '@{decorator}' property '{property}' in the custom component '{name}' cannot be initialized here (forbidden to specify)."
                )
            },
        );
    }
    for (at, name, property, code) in super::super::required_not_initialized_violations(source) {
        let message = if code == "10905316" {
            format!("The property '{property}' in the custom component '{name}' is missing (mandatory to specify).")
        } else {
            format!(
                "'@Require' decorated '{property}' must be initialized through the component constructor."
            )
        };
        checker.push("ERROR", code, at, message);
    }
    for (at, message) in v1_property_of_v2_violations(facts) {
        checker.push("ERROR", "10905348", at, message);
    }
    for (at, message) in v2_decorator_on_method_violations(facts) {
        checker.push("ERROR", "10905346", at, message);
    }
    for (at, code, message) in track_trace_violations(facts) {
        checker.push("ERROR", code, at, message);
    }
}

fn computed_rules(checker: &mut Checker<'_>, facts: &Facts<'_>) {
    for at in computed_on_field_violations(facts) {
        checker.push(
            "ERROR",
            "10505001",
            at,
            "Decorator function return type is 'void | TypedPropertyDescriptor<unknown>' but is expected to be 'void' or 'any'. Type 'TypedPropertyDescriptor<unknown>' is not assignable to type 'void'."
                .to_string(),
        );
        checker.push(
            "ERROR",
            "10505001",
            at,
            "Unable to resolve signature of property decorator when called as an expression."
                .to_string(),
        );
        checker.push(
            "ERROR",
            "10905116",
            at,
            "'@Computed' can only decorate 'GetAccessor'.".to_string(),
        );
    }
    for at in computed_setter_violations(facts) {
        checker.push(
            "ERROR",
            "10905130",
            at,
            "A property decorated by '@Computed' cannot define a set method.".to_string(),
        );
    }
}

fn source_text_rules(
    checker: &mut Checker<'_>,
    file: &str,
    source: &str,
    facts: &Facts<'_>,
    model: &crate::build::stage::program::FileModel<'_>,
) {
    for at in super::super::kit_namespace_import_violations(source) {
        checker.push(
            "ERROR",
            "10311007",
            at,
            "Namespace import or export of Kit is not supported currently.".to_string(),
        );
    }
    for at in super::super::concurrent_on_method_violations(source) {
        checker.push(
            "ERROR",
            "10905123",
            at,
            "'@Concurrent' can not be used on method, please use it on function declaration."
                .to_string(),
        );
    }
    for (at, code, message) in declaration_decorator_violations(facts) {
        checker.push("ERROR", code, at, message);
    }
    for (at, code, message) in
        super::super::extend_scope_violations(&super::super::mask_literals(source))
    {
        checker.push("ERROR", code, at, message);
    }
    for (at, severity, code, message) in member_multi_decorator_violations(facts) {
        checker.push(severity, code, at, message);
    }
    for (at, code, message) in anonymous_struct_violations(facts) {
        checker.push("ERROR", code, at, message);
    }
    if super::super::anonymous_struct_of(source) && model.is_page(file) {
        checker.push_file_level(
            "ERROR",
            "10905402",
            "A page configured in 'main_pages.json or build-profile.json5' must have one and only one '@Entry' decorator."
                .to_string(),
        );
    }
    for at in super::super::extend_argument_count_violations(source) {
        checker.push(
            "ERROR",
            "10905108",
            at,
            "'@Extend' should have one and only one parameter.".to_string(),
        );
    }
}

fn declared_names(checker: &mut Checker<'_>, source: &str, facts: &Facts<'_>) {
    for (offset, name, is_class) in declared_type_names(facts) {
        if trace::Switch::GlobalDebug.on() {
            eprintln!(
                "[decl] {name} class={is_class} sdk={:?}",
                super::super::sdk_declares(&name)
            );
        }
        if is_class
            && !super::super::is_module_source(source)
            && super::super::sdk_declares(&name) == Some(true)
        {
            checker.push(
                "ERROR",
                "10505001",
                offset,
                format!("Cannot redeclare block-scoped variable '{name}'."),
            );
        }
    }
    let known = known_components();
    for offset in component_name_collisions(facts, &known) {
        if super::super::is_module_source(source) {
            continue;
        }
        checker.push(
            "ERROR",
            "10605004",
            offset,
            "Use unique names for types and namespaces. (arkts-unique-names)".to_string(),
        );
    }
}

fn page_entry_rules(checker: &mut Checker<'_>, source: &str, facts: &Facts<'_>) -> Option<usize> {
    let (entries, components) = structure_counts(facts);
    let entry_on_class = {
        let mut pending_entry = false;
        let mut found = false;
        for (_, line) in checker.line_index.lines() {
            let trimmed = line.trim_start();
            if trimmed == "@Entry" {
                pending_entry = true;
                continue;
            }
            if trimmed.is_empty() {
                continue;
            }
            if pending_entry {
                if trimmed.starts_with("class ") || trimmed.starts_with("export class ") {
                    found = true;
                    break;
                }
                pending_entry = false;
            }
        }
        found
    };
    if entry_on_class {
        let entry_at = checker.line_index.lines().find_map(|(offset, line)| {
            (line.trim_start() == "@Entry").then(|| (offset, line.len() - line.trim_start().len()))
        });
        if let Some((this_line, indent)) = entry_at {
            checker.push(
                "ERROR",
                "10905337",
                this_line + indent + 1,
                "The '@Entry' decorator can only be used with 'struct'.".to_string(),
            );
        }
        return None;
    }
    if components == 0 && entries == 0 && !source.contains("export ") {
        checker.push_file_level(
            "ERROR",
            "10905402",
            "A page configured in 'main_pages.json or build-profile.json5' must have one and only one '@Entry' decorator."
                .to_string(),
        );
        checker
            .out
            .sort_by(|a, b| (a.line, a.column, a.code).cmp(&(b.line, b.column, b.code)));
        super::super::FILE_LEVEL_LINTER.with(|cell| cell.set(true));
        return None;
    }
    if entries > 1 {
        checker.push_file_level(
            "ERROR",
            "10905231",
            "A page can't contain more than one '@Entry' decorator.".to_string(),
        );
    }
    Some(entries)
}

fn page_struct_member_rules(checker: &mut Checker<'_>, source: &str, facts: &Facts<'_>) {
    let mut members_with_styles = checker.members.clone();
    for set in members_with_styles.values_mut() {
        for style in &checker.style_names {
            set.insert(style.clone());
        }
    }
    let masked = super::super::mask_literals(source);
    let inherited: HashSet<String> = struct_heritage_violations(facts)
        .into_iter()
        .map(|(_, name)| name)
        .collect();
    for (offset, message) in
        super::super::struct_member_violations(&masked, &members_with_styles, &inherited)
    {
        checker.push("ERROR", "10505001", offset, message);
    }
    let struct_fields = struct_field_types(facts);
    for (offset, message) in super::super::component_argument_violations(source, &struct_fields) {
        checker.push("ERROR", "10505001", offset, message);
    }
    for (offset, message) in super::super::field_assignment_violations(source, &struct_fields) {
        checker.push("ERROR", "10505001", offset, message);
    }
}

fn page_external_component_rules(checker: &mut Checker<'_>, source: &str, facts: &Facts<'_>) {
    for (local, imported) in external_component_imports(facts) {
        if let Some(members) = super::super::external_component(imported.as_str()) {
            let expected = format!(
                "{{ {} }}",
                members
                    .iter()
                    .map(|(name, spelling)| format!("{name}?: {spelling};"))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            let needle = format!("{local}(");
            let mut from = 0usize;
            while let Some(at) = source[from..].find(&needle) {
                let start = from + at;
                let open = start + needle.len() - 1;
                let Some(close) = super::super::matching_paren(source, open) else {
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
                let spelled_items: Vec<String> = super::super::split_top_level(&body[..end])
                    .iter()
                    .filter_map(|item| {
                        let colon = item.find(':')?;
                        let key = item[..colon].trim();
                        let spelling = super::super::literal_spelling(item[colon + 1..].trim());
                        if key.is_empty() || spelling.is_empty() {
                            return None;
                        }
                        Some(format!("{key}: {spelling};"))
                    })
                    .collect();
                let literal = format!("{{ {} }}", spelled_items.join(" "));
                for item in super::super::split_top_level(&body[..end]) {
                    let Some(colon) = item.find(':') else {
                        continue;
                    };
                    let key = item[..colon].trim();
                    if members.iter().any(|(name, _)| name == key) {
                        continue;
                    }
                    let key_at = body[..end]
                        .find(key)
                        .map(|offset| body_start + offset)
                        .unwrap_or(body_start);
                    checker.push(
                        "ERROR",
                        "10505001",
                        key_at,
                        format!(
                            "Argument of type '{literal}' is not assignable to parameter of type '{expected}'. Object literal may only specify known properties, and '{key}' does not exist in type '{expected}'."
                        ),
                    );
                }
            }
        }
    }
}

fn page_ui_node_rules(checker: &mut Checker<'_>, source: &str, _facts: &Facts<'_>) {
    // The two `&Program` readings in this helper (`functions_with_rest` and
    // `struct_link_and_regular_fields`) feed the `UiView` arms only, which are `None` on this
    // base; `ui_typed::ui_node` answers the same rules from `UiFile`. What is left is the one
    // shared block: `@Sendable` type aliases.
    let extra = super::super::sendable_type_alias_diagnostics(&checker.file, source);
    checker.out.extend(extra);
}

fn page_text_rules(checker: &mut Checker<'_>, source: &str, facts: &Facts<'_>) {
    for (offset, code, message) in export_assignment_violations(facts) {
        checker.push("ERROR", code, offset, message.to_string());
    }
    let methods_for_text = class_method_names(facts);
    let locals_for_text = checker.class_locals.clone();
    for (offset, message) in
        super::super::text_method_reassignments(source, &methods_for_text, &locals_for_text)
    {
        checker.push("ERROR", "10605052", offset, message);
    }
    let field_types_for_text = struct_object_field_types(facts);
    let members_for_text = checker.member_types.clone();
    for (offset, message) in
        super::super::text_field_member_reads(source, &field_types_for_text, &members_for_text)
    {
        checker.push("ERROR", "10505001", offset, message);
    }
    for (offset, message) in super::super::duplicate_reexport_names(source) {
        checker.push("ERROR", "10505001", offset, message);
    }
    let arity_for_text = checker.arity.clone();
    for (offset, message) in super::super::text_arity_calls(source, &arity_for_text) {
        checker.push("ERROR", "10505001", offset, message);
    }
    for (offset, message) in super::super::text_missing_literal_fields(source) {
        checker.push("ERROR", "10505001", offset, message);
    }
    for (offset, message) in super::super::text_generic_literal_calls(source) {
        checker.push("ERROR", "10505001", offset, message);
    }
    for (offset, message) in super::super::text_any_unknown_casts(source) {
        checker.push("ERROR", "10605008", offset, message);
    }
    let system_reads = super::super::system_member_reads(source, &checker.default_system_imports);
    for (offset, message) in system_reads {
        checker.push("ERROR", "10505001", offset, message);
    }
    let components_for_ui = known_components();
    for (offset, code, message) in
        super::super::ui_in_struct_without_build(source, &components_for_ui)
    {
        checker.push("ERROR", code, offset, message);
    }
    for (offset, code, message) in super::super::missing_resource_refs(source) {
        checker.push("ERROR", code, offset, message);
    }
    for (name, at) in declaration_merges(facts) {
        checker.push(
            "ERROR",
            "10605103",
            at,
            "Declaration merging is not supported (arkts-no-decl-merging)".to_string(),
        );
        if source[at..].starts_with("interface ") && components_for_ui.contains(&name) {
            checker.push(
                "ERROR",
                "10605004",
                at + "interface ".len(),
                "Use unique names for types and namespaces. (arkts-unique-names)".to_string(),
            );
        }
    }
    let signature_table = checker.index_signatures.clone();
    let mut signature_offsets: Vec<usize> = signature_table.values().map(|(at, _)| *at).collect();
    signature_offsets.sort_unstable();
    for at in signature_offsets {
        checker.push(
            "ERROR",
            "10605017",
            at,
            "Indexed signatures are not supported (arkts-no-indexed-signatures)".to_string(),
        );
    }
    for (offset, message) in super::super::index_signature_literal_violations(
        source,
        &super::super::record_alias_types(source),
    ) {
        let code = if message.starts_with("Object literal must") {
            "10605038"
        } else {
            "10505001"
        };
        checker.push("ERROR", code, offset, message);
    }
    for (offset, message) in
        super::super::index_signature_literal_violations(source, &signature_table)
    {
        let code = if message.starts_with("Object literal must") {
            "10605038"
        } else {
            "10505001"
        };
        checker.push("ERROR", code, offset, message);
    }
}

fn page_static_and_instance_rules(checker: &mut Checker<'_>, source: &str, facts: &Facts<'_>) {
    let statics: Vec<(String, Vec<String>)> = checker
        .statics
        .iter()
        .map(|(class, members)| (class.clone(), members.iter().cloned().collect()))
        .collect();
    let suppressed_lines = checker.standalone_this_lines.clone();
    for (class, members) in &statics {
        for member in members {
            for offset in super::super::this_member_offsets(source, member) {
                if suppressed_lines.contains(&checker.position(offset).0) {
                    continue;
                }
                checker.push(
                    "ERROR",
                    "10505001",
                    offset,
                    trace_rule("L4631", format!(
                        "Property '{member}' does not exist on type '{class}'. Did you mean to access the static member '{class}.{member}' instead?"
                    )),
                );
            }
        }
    }
    let class_names: Vec<String> = statics.iter().map(|(class, _)| class.clone()).collect();
    let variables = super::super::variable_class_types(source, &class_names);
    for (class, members) in &statics {
        for member in members {
            if super::super::class_has_instance_member(source, class, member) {
                continue;
            }
            for offset in super::super::instance_member_offsets(source, &variables, class, member) {
                checker.push(
                    "ERROR",
                    "10505001",
                    offset,
                    trace_rule("L4664", format!(
                        "Property '{member}' does not exist on type '{class}'. Did you mean to access the static member '{class}.{member}' instead?"
                    )),
                );
            }
        }
    }
    for (offset, name, entry) in undecorated_structs(facts) {
        let message = format!(
            "Decorator '@Component', '@ComponentV2', or '@CustomDialog' is missing for struct '{name}'."
        );
        if entry {
            checker.push("WARN", "-", offset, message);
        } else {
            checker.push("ERROR", "10905233", offset, message);
        }
    }
}

#[cfg(all(test, feature = "syntax"))]
mod tests;
