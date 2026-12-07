// ets_transpile component expansion: `struct` → `ViewPU` / `ViewV2` class.
//
// Two protocols, one file each way (goldens: state-field, component-v2, reusable,
// 2026-11-05):
//
// V1 (`@Component` → `ViewPU`, process_component_class.js / process_component_member.js):
//   - header polyfill for `finalizeConstruction`;
//   - `interface <Name>_Params` with every field, optional, in source order;
//   - constructor(parent, params, __localStorage, elmtId = -1, paramsLambda =
//     undefined, extraInfo) with `paramsGenerator_`, then one backstore per decorated
//     field (`ObservedPropertySimplePU`/`ObjectPU`, `SynchedProperty*PU`,
//     `createStorageLink`/`Prop`, `initializeConsume`) in source order;
//   - lifecycle members: setInitiallyProvidedValue / updateStateVars /
//     purgeVariableDependenciesOnElmtId / aboutToBeDeleted, plus
//     `updateRecycleElmtId` for `@Reusable`;
//   - typed accessors (`private __x: <backstore><T>` + get/set; `@ObjectLink` has no setter)
//     interleaved with plain field declarations, then user methods;
//   - build() expands into initialRender() (view emission, T3b).
//
// V2 (`@ComponentV2` → `ViewV2`, process_struct_componentV2.js):
//   - no `_Params` interface and no backstores: the decorated members are kept verbatim
//     (`@Param` without `@Once` becomes `readonly`), the constructor calls `initParam` /
//     assigns, and `resetStateVarsOnReuse` resets every member (`resetParam`,
//     `resetConsumer`, `resetComputed`, `resetMonitorsOnReuse`);
//   - `updateStateVars` exists only when the struct declares `@Param` fields.
//
// A file may declare both; each struct picks its own base class.

// The masking-pass reader's inputs: a `syntax` build reads components off the typed tree and
// keeps this whole chain for the mask arm and the C4 gates only (see
// `read_component_file_fallback`).

use crate::build::stage::process_component_class::{
    context_stack_header, emit_class, emit_params, file_facts, reusable_v2_reflect_function,
};
use crate::build::stage::utils::protocol_for;
use crate::build::stage::utils::{
    ComponentFile, ComponentInfo, Protocol, V1_PROTOCOL, V2_DECORATORS,
};

pub(crate) fn parse_components(
    source: &str,
    project_builders: &[String],
) -> Result<Vec<ComponentInfo>, String> {
    Ok(read_component_file(source, project_builders)?.components)
}

pub(crate) fn read_component_file(
    source: &str,
    project_builders: &[String],
) -> Result<ComponentFile, String> {
    // P7-A (2026-12-05): with `syntax` on (the default) the typed tree is the only production
    // reading of a component file. The whole file comes off one typed parse (P4 batch 6): the six
    // declaration tables, the member payloads as source ranges, the component facts and the
    // positions. Batch 7 answers the two text rewrites on the tree as well, so neither
    // `preprocess` nor `rewrite_builders_with_shifts` is called from this path.
    //
    // The typed reader is the only reader: the masked pass it used to fall back to is gone with
    // the retired front end, and answering a refused file with it would put a second reader on
    // the production path. A file the typed reader refuses is an error.
    #[cfg(feature = "syntax")]
    {
        if let Some(file) = typed_file::read(source, project_builders) {
            return Ok(file);
        }
        Err(format!(
            "the typed reader refused this `.ets` file ({} bytes)",
            source.len()
        ))
    }
    #[cfg(not(feature = "syntax"))]
    {
        let _ = (source, project_builders);
        Err(String::from(
            "reading a `.ets` file needs a build with the `syntax` feature",
        ))
    }
}

/// `stateObjectCollection` (`process_component_member.js`): a Set of member names filled as
/// structs are processed and never cleared, so a name that is object-typed in one struct is read
/// through `ObservedObject.GetRawObject` wherever it appears afterwards — even in a struct that
/// declares it `string` (measured: clashbox `entry/components/Common/Common.ets`, where
/// `Nothing`'s `@State name: Resource` is what makes `skipRowList`'s `@State name: string` read
/// wrap). The reference's set spans the whole compilation; hvolt lowers one file at a time, so
/// the approximation is this file's structs in declaration order — a name registered by a later
/// struct is not seen, and a name registered only in another file is not seen either (known gap).
pub(crate) fn accumulate_object_members(
    components: &[ComponentInfo],
    local: &mut crate::build::stage::process_component_class::FileFacts,
) {
    let mut accumulated: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut ordered: Vec<&ComponentInfo> = components.iter().collect();
    ordered.sort_by_key(|component| component.declaration_offset);
    for component in ordered {
        accumulated.extend(
            crate::build::stage::process_component_build::own_object_members(component, local),
        );
        local
            .object_members
            .insert(component.declaration_offset, accumulated.clone());
    }
}

/// Attach every struct's typed `build()` reading for `emit_initial_render` (P4 batch 4).
///
/// The reading runs once per file: `typed_ui::build_bodies_with` parses the source with the
/// grammar and applies the two body rewrites on the tree, each struct under its own
/// `stateObjectCollection` and `builderLikeCollection` ([`typed_ui::read_context`]).
///
/// A body is matched to its struct by **declaration offset**, not by name: an anonymous
/// `struct` (`fixtures/struct-unnamed`) has no name to key a table by, and the two readers
/// already identify a declaration by where it starts.
#[cfg(feature = "syntax")]
fn attach_typed_bodies(
    source: &str,
    mut file: ComponentFile,
    local: &crate::build::stage::process_component_class::FileFacts,
) -> ComponentFile {
    use crate::build::stage::process_component_build::typed_ui;
    let contexts: std::collections::BTreeMap<usize, typed_ui::ReadCtx> = file
        .components
        .iter()
        .map(|component| {
            (
                component.declaration_offset,
                typed_ui::read_context(component, local),
            )
        })
        .collect();
    let mut bodies = typed_ui::build_bodies_with(source, &contexts);
    for component in &mut file.components {
        let Some(index) = bodies
            .iter()
            .position(|build| build.offset == component.declaration_offset)
        else {
            continue;
        };
        let build = bodies.swap_remove(index);
        component.typed_render = Some(crate::build::stage::utils::TypedRender {
            items: build.items,
            builders: build.builders,
        });
    }
    file
}

/// One component declaration's identifying facts, as the typed tree answers them (P4 step 2).
///
/// A plain struct, not a type inside [`typed_tables`], because the reader below takes it with
/// the `syntax` feature off as an empty slice: the default build keeps reading the five fields
/// off the decorators its `oxc` parse reports.
#[allow(dead_code)] // built only under `syntax`; read by both builds
pub(crate) struct TypedComponentFacts {
    name: String,
    /// Where the declaration starts, in **source** coordinates, decorators included.
    /// [`prepared_offset`] translates it into the masked text's coordinate where it is read.
    declaration_offset: usize,
    is_entry: bool,
    is_dialog: bool,
    is_v2: bool,
    is_reusable: bool,
}

/// The typed-tree reading of the tables the masking pass answers (P4 step 3), and of the five
/// fields a component declaration is identified by (P4 step 2).
///
/// `mask_builder_decorators_with_locals` answers two things at once: the text a TypeScript
/// parser can read, and six tables describing what it blanked. Only the tables are read here,
/// off the facade:
///
/// | table | facade answer |
/// |---|---|
/// | `builders` — top-level `@Builder` / `@LocalBuilder` function names | `Entry::decorators` |
/// | `locals` — struct-level `@Builder` / `@LocalBuilder` method names | `Entry::members` + `Member::decorators` |
/// | `extends` — `@Extend(Comp) function name(params) { .attr(…) }` | last decorator + `StatementShape::ExtendAttribute` |
/// | `styles` — `@Styles` declarations, top-level and member | same |
/// | `animatable_extends` — `@AnimatableExtend(Comp) function name(…)` | `Entry::decorators` |
///
/// A component declaration is answered too (`ItemKind::Component`): its decorator names decide
/// `is_entry` / `is_dialog` / `is_v2` / `is_reusable`, and the first decorator's byte starts
/// `declaration_offset`.
///
/// **What stays on the masking pass**: the text itself. The body strings this module does not
/// answer (`build_body`, a method's text, a `@Builder` function body) are parsed downstream by
/// `process_component_build::parse` with `oxc`, and that reader's contract is the masked text —
/// a child block written as a trailing arrow callback, `@Concurrent` erased, `Context.animateTo`
/// rewritten, `struct` spelled `class`. Replacing that reader is `process_component_build`'s
/// rewrite, not this file's; here the mask's text is taken and its tables are not.
///
/// The masking pass reads a declaration decorator only when it is the **last** one in the run
/// (`tokens.get(after).is_some_and(|t| t.is_punct('@'))` skips an `@Extend` that has another
/// decorator after it), so this reader does the same; `fixtures/extend-animatable-conflict`
/// (`@Extend(Text)` then `@AnimatableExtend(Text)`) is what pins which decorator wins.
#[cfg(feature = "syntax")]
pub(crate) mod typed_tables {
    use crate::build::ets::{ExtendFn, StyleFn};
    use crate::syntax::ast::{
        BuilderAttribute, Decorator, ItemKind, Items, StatementShape, SyntaxTree,
    };
    use crate::syntax::query::decl::Declarations;

    /// The six tables, in the shape `Masked` carries them, plus the component facts.
    pub(crate) struct Tables {
        pub(crate) builders: Vec<String>,
        pub(crate) locals: Vec<String>,
        pub(crate) extends: Vec<ExtendFn>,
        pub(crate) styles: Vec<StyleFn>,
        pub(crate) animatable_extends: Vec<(String, String)>,
        pub(crate) components: Vec<super::TypedComponentFacts>,
    }

    /// Read every table (and the components' facts) off `source`.
    ///
    /// `None` for a file the grammar cannot read or had to recover: the caller then keeps the
    /// masking pass's tables, the same way it already refuses a file the masked parse rejects.
    pub(crate) fn read(source: &str) -> Option<Tables> {
        let tree = SyntaxTree::parse(source).ok()?;
        if !tree.errors().is_empty() {
            return None;
        }
        let mut tables = Tables {
            builders: Vec::new(),
            locals: Vec::new(),
            extends: Vec::new(),
            styles: Vec::new(),
            animatable_extends: Vec::new(),
            components: Vec::new(),
        };
        for entry in Declarations::of(&tree).entries() {
            let decorators: Vec<Decorator> = entry.decorators().collect();
            let names: Vec<String> = decorators.iter().filter_map(Decorator::name).collect();
            let kind = entry.kind();

            // The masked reader walks the parsed program's **top-level** statements, so a
            // declaration nested in a namespace or a block is not a component it reports.
            if kind == ItemKind::Component && entry.depth() == 0 {
                let start = decorators
                    .first()
                    .map_or_else(|| entry.item().start(), Decorator::start);
                tables.components.push(super::TypedComponentFacts {
                    name: entry.name().unwrap_or_default().to_string(),
                    declaration_offset: start,
                    is_entry: names.iter().any(|name| name == "Entry"),
                    is_dialog: names.iter().any(|name| name == "CustomDialog"),
                    is_v2: names
                        .iter()
                        .any(|name| super::V2_DECORATORS.contains(&name.as_str())),
                    is_reusable: names.iter().any(|name| name == "Reusable"),
                });
            }

            // A `@Builder` / `@LocalBuilder` **function** is a child-block-taking name. The
            // masking pass names it from any decorator in the run (it never decides the
            // declaration's shape), so this walks the whole run too.
            if matches!(kind, ItemKind::Function | ItemKind::ArktsFunction) {
                for name in &names {
                    if name == "Builder" || name == "LocalBuilder" {
                        if let Some(declared) = entry.name() {
                            push_unique(&mut tables.builders, declared);
                        }
                    }
                }
            }

            // The declaration decorator, only when it is the last one in the run.
            if let Some(last) = decorators.last() {
                let declared = last.name().unwrap_or_default();
                let from = last.span().1;
                let component = last
                    .arguments()
                    .first()
                    .map(|argument| argument.text())
                    .unwrap_or_default();
                let callable = matches!(kind, ItemKind::Function | ItemKind::ArktsFunction);
                match declared.as_str() {
                    "Extend" | "Styles" if callable => {
                        if let Some(name) = entry.name() {
                            let body = chain(source, entry.declaration().block_items());
                            let params = params_text(source, from, entry.item().span().1);
                            if declared == "Extend" {
                                tables.extends.push(ExtendFn {
                                    name: name.to_string(),
                                    comp: component,
                                    params_text: params,
                                    body,
                                    order: last.start(),
                                    source_order: last.start(),
                                });
                            } else {
                                // A top-level `@Styles function` is visible to every component
                                // in the file and is recorded with no parameter text even when
                                // it writes one (the masking pass hard-codes the empty string).
                                tables.styles.push(StyleFn {
                                    comp: String::new(),
                                    name: name.to_string(),
                                    body,
                                    params_text: String::new(),
                                    order: last.start(),
                                });
                            }
                        }
                    }
                    "AnimatableExtend" if callable && !component.is_empty() => {
                        if let Some(name) = entry.name() {
                            let declared = (component, name.to_string());
                            if !tables
                                .animatable_extends
                                .iter()
                                .any(|existing| existing == &declared)
                            {
                                tables.animatable_extends.push(declared);
                            }
                        }
                    }
                    _ => {}
                }
            }

            // The struct-level `@Builder` / `@LocalBuilder` methods (the mask's `locals`), and
            // the member `@Extend` / `@Styles` declarations. A member is not an entry of its
            // own, so it is read off the owner's member table here.
            if !matches!(
                kind,
                ItemKind::Class | ItemKind::Struct | ItemKind::Component
            ) {
                continue;
            }
            let owner = entry.name().unwrap_or_default().to_string();
            for member in entry.members() {
                let decorators: Vec<Decorator> = member.decorators().collect();
                let Some(name) = member.name() else {
                    continue;
                };
                for decorator in &decorators {
                    let Some(declared) = decorator.name() else {
                        continue;
                    };
                    if declared != "Builder" && declared != "LocalBuilder" {
                        continue;
                    }
                    // `struct_member_name` walks from the decorator to the declaration and
                    // answers the first token that is neither a decorator nor a modifier; a
                    // comment line between the two is a token of its own, so the pass answers
                    // nothing and the member never enters the table. Reproduced here: the
                    // tables answer what today's path answers.
                    if named_after_decorator(source, decorator.span().1, member.span().0) {
                        push_unique(&mut tables.locals, &name);
                    }
                }
                let Some(last) = decorators.last() else {
                    continue;
                };
                let declared = last.name().unwrap_or_default();
                if !matches!(declared.as_str(), "Extend" | "Styles") {
                    continue;
                }
                // `read_member`'s guards, on the declaration's own source range: the pass
                // requires the member's name to follow the decorator immediately and the
                // body's `{` to follow the parameter list immediately (`content(): void {}`
                // writes a return type, and the pass then reads no declaration at all).
                let Some(body) = member.block_body() else {
                    continue;
                };
                let Some((params, brace)) = masked_member(source, last.span().1, member.span().1)
                else {
                    continue;
                };
                if brace != body.span().0 {
                    continue;
                }
                let links = chain(source, body.items());
                if declared == "Extend" {
                    tables.extends.push(ExtendFn {
                        name: name.clone(),
                        comp: last
                            .arguments()
                            .first()
                            .map(|argument| argument.text())
                            .unwrap_or_default(),
                        params_text: params,
                        body: links,
                        order: last.start(),
                        source_order: last.start(),
                    });
                } else {
                    tables.styles.push(StyleFn {
                        comp: owner.clone(),
                        name,
                        body: links,
                        params_text: params,
                        order: last.start(),
                    });
                }
            }
        }
        Some(tables)
    }

    /// The masking pass's **text** with the typed six tables in their place (P4 batch 3).
    ///
    /// The attribute chain a block writes, link by link: `.fontSize(20)` → `("fontSize", ["20"])`.
    fn chain(source: &str, items: Items) -> Vec<(String, Vec<String>)> {
        let mut chain = Vec::new();
        for item in items {
            let Some(StatementShape::ExtendAttribute(statement)) = item.statement_shape() else {
                continue;
            };
            for attribute in statement.attributes() {
                chain.push((attribute.name().to_string(), arguments(source, &attribute)));
            }
        }
        chain
    }

    /// One link's argument texts, split the way the masking pass's `parse_attribute_chain`
    /// splits them (top-level commas, trimmed, empty pieces dropped).
    fn arguments(source: &str, attribute: &BuilderAttribute) -> Vec<String> {
        let (start, end) = attribute.span();
        let Some(offset) = source.get(start..end).and_then(|text| text.find('(')) else {
            return Vec::new();
        };
        let open = start + offset;
        let Some(close) = crate::build::lex::matching_delimiter(source, open) else {
            return Vec::new();
        };
        crate::build::lex::split_top_level_commas(&source[open + 1..close])
            .into_iter()
            .map(|argument| argument.trim().to_string())
            .filter(|argument| !argument.is_empty())
            .collect()
    }

    /// The raw text between a declaration's parentheses (`size: number`), trimmed.
    ///
    /// `from` is the byte after the declaration's last decorator, so the decorator's own
    /// argument list (`@Extend(Text)`) is not the one that is read.
    fn params_text(source: &str, from: usize, to: usize) -> String {
        let to = to.min(source.len());
        let Some(prefix) = source.get(from..to) else {
            return String::new();
        };
        let Some(offset) = prefix.find('(') else {
            return String::new();
        };
        let open = from + offset;
        let Some(close) = crate::build::lex::matching_delimiter(source, open) else {
            return String::new();
        };
        if close > to {
            return String::new();
        }
        source[open + 1..close].trim().to_string()
    }

    /// Whether the masking pass's token scan would reach the member's name: `read_member`
    /// takes the very next token as the declaration's name, so a **comment** between the
    /// decorator and the declaration makes it answer nothing.
    fn named_after_decorator(source: &str, from: usize, to: usize) -> bool {
        let Some(gap) = source.get(from..to) else {
            return false;
        };
        !crate::build::lex::tokenize(gap)
            .iter()
            .any(|token| token.kind == crate::build::lex::Kind::Comment)
    }

    /// `read_member`'s two guards, on the declaration's source range: the first token after
    /// the decorator is an identifier (the pass's name), and the first token after the
    /// parameter list is the body's `{`. `content(): void {}` writes a return type there, and
    /// the pass reads no declaration for it.
    ///
    /// Returns the parameter text and the body's `{` offset when the pass would read it.
    fn masked_member(source: &str, from: usize, to: usize) -> Option<(String, usize)> {
        let to = to.min(source.len());
        let slice = source.get(from..to)?;
        let mut tokens = crate::build::lex::tokenize(slice).into_iter();
        let name = tokens.next()?;
        if name.kind != crate::build::lex::Kind::Ident {
            return None;
        }
        let open = tokens.find(|token| token.is_punct('('))?;
        let close = crate::build::lex::matching_delimiter(source, from + open.start)?;
        let rest = source.get(close + 1..to)?;
        let brace = crate::build::lex::tokenize(rest).into_iter().next()?;
        if !brace.is_punct('{') {
            return None;
        }
        Some((
            source[from + open.end..close].trim().to_string(),
            close + 1 + brace.start,
        ))
    }

    fn push_unique(names: &mut Vec<String>, name: &str) {
        if !names.iter().any(|existing| existing == name) {
            names.push(name.to_string());
        }
    }
}

/// Lay out one expansion's statements into the staged text: each statement trimmed at its end,
/// an empty one dropped, one newline after every statement kept.
///
/// The statements are the pieces the lowerings wrote -- a source slice kept whole, an import
/// clause, a class expansion, a route footer -- so nothing here re-prints them: the text is the
/// spelling its producer gave it. The printer this replaces rewrote every statement through a
/// code generator, which is the second implementation of syntax D11-7b deletes with `oxc`.
fn statements_text(items: &[String]) -> String {
    let mut out = String::new();
    for item in items {
        let trimmed = item.trim_end();
        if trimmed.is_empty() {
            continue;
        }
        out.push_str(trimmed);
        out.push('\n');
    }
    out
}

/// Expand a component file to the .ts text es2abc compiles.
/// Which component protocol an expansion targets.
///
/// The two generations share the file-level scaffolding (`initialRender`, `rerender`,
/// `paramsLambda`, the route footer) but not the class body: V1 builds `__` backstores with
/// get/set accessors and lifecycle stubs, V2 keeps the decorated members and lets `ViewV2`
/// observe them (process_component_class.js vs process_struct_componentV2.js; measured:
/// state-field and component-v2 goldens, 2026-11-05). The flag picks the body emitter.
pub fn expand_component_file(
    source: &str,
    opts: &crate::build::lower::ets_transpile::TranspileOptions,
) -> Result<String, String> {
    expand_component_file_with(source, opts, V1_PROTOCOL)
}

pub fn expand_component_file_with(
    source: &str,
    opts: &crate::build::lower::ets_transpile::TranspileOptions,
    protocol: Protocol,
) -> Result<String, String> {
    // One read of the file: the masking pass blanks the `@Styles`/`@Extend` bodies (attribute
    // chains no parser accepts) at identical offsets, `struct` becomes `class`, child blocks are
    // rewritten, and the imports and components below all come from that single parse.
    let file = read_component_file(source, opts.project_builders)?;
    // A file with no struct but with helpers still has to be expanded: the reference expands
    // every top-level `@Builder function` wherever it stands, and a `PipManager.ets` has no
    // view class to hang them on. When there is nothing to expand the caller keeps its plain
    // path, which is the only other route.
    if file.components.is_empty() {
        if file.builders.is_empty() && file.extends.is_empty() {
            return Err("no @Component found".to_string());
        }
        let kits = crate::build::stage::process_import::load_kit_configs(opts.kit_config_dirs)
            .unwrap_or_default();
        return expand_helper_file(&file, source, &kits, page_coordinate(opts).as_deref());
    }
    let mut local = file_facts(source);
    accumulate_object_members(&file.components, &mut local);
    #[cfg(feature = "syntax")]
    let file = attach_typed_bodies(source, file, &local);
    let components = &file.components;
    let comp = &components[0];

    if let Some(route) = &opts.route {
        // The coordinate names the file the way the reference does: module root, source root,
        // then the page path with its extension.
        crate::build::ets_compile::set_source_page(&format!(
            "{}/src/main/ets/{}.ets",
            route.module, route.page
        ));
        crate::build::ets_compile::set_compile_har(route.compile_har);
    }
    // The file is a list of statements in the order the reference emits them. Nothing here
    // decides how a statement is spelled: `statements_text` lays every one of them out as
    // written, one per line.
    let mut items: Vec<String> = Vec::new();
    // Header polyfill. Always `ViewPU`: the reference's `checkFinalizeConstruction` names that
    // class even for a file whose structs all lower to `ViewV2`.
    items.push(
        "if (!(\"finalizeConstruction\" in ViewPU.prototype)) {\n    Reflect.set(ViewPU.prototype, \"finalizeConstruction\", () => { });\n}"
            .to_string(),
    );
    // The `@LocalBuilder` facts of the whole file, read once: `validate_ui_syntax.js`
    // `setLocalBuilderInFile` sets `hasLocalBuilderInFile` from the file's decorators, and
    // `process_ui_syntax.js` `processUISyntax` then unshifts `checkContextStack()` ahead of the
    // `_Params` interfaces, i.e. right after `checkFinalizeConstruction()`.
    if local.present {
        items.push(context_stack_header().to_string());
    }
    // `hasReusableV2`: `process_ui_syntax.js` unshifts the reflect helper the file's
    // `@ReusableV2` class is decorated with, once per file, between `checkContextStack()` and
    // the `_Params` interfaces (`l.hasReusableV2 && a.unshift(createReusableV2ReflectFunction())`).
    if local.has_reusable_v2 {
        items.push(reusable_v2_reflect_function().to_string());
    }
    // Every `_Params` interface sits ahead of every class, and the reference lists them in
    // reverse declaration order (the last struct's interface comes first). V2 structs have
    // none: their constructor reads the raw `params` object.
    for extra in components
        .iter()
        .rev()
        .filter(|c| !protocol_for(c, protocol).v2)
    {
        let mut params = String::new();
        emit_params(&mut params, extra);
        items.push(params);
    }
    // Imports, each emitted statement kept whole: a statement spread over several lines is
    // emitted as written, so a comment inside its binding list survives.
    let kits: std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, crate::build::stage::process_import::KitEntry>,
    > = crate::build::stage::process_import::load_kit_configs(opts.kit_config_dirs)
        .unwrap_or_default();
    // One emitted statement per import node. A clause spread over several lines, or carrying a
    // comment, comes out whole because the text is the node's own span.
    for import in &file.imports {
        items.extend(crate::build::stage::process_import::emit_import(
            import,
            &file.value_used,
            &kits,
        ));
    }
    // Every piece is emitted where its declaration stood: the reference keeps source order
    // across plain statements, `@Builder`/`@Extend` helpers, `export { … }` / `export default`
    // and the classes alike (`fixtures/barrel-comment`: an `export { X } from '…'` written
    // first comes out first; `fixtures/import-forms`: `export { Area };`,
    // `export { Area as AreaAlias } from …` and `export default class Widget` come out in the
    // order they were written, after the struct). Nothing is deferral: a statement written
    // after the code that uses it stays there, which is what the reference does with
    // `export default class Widget` and its earlier `Widget.tag` read.
    // across plain statements, `@Builder`/`@Extend` helpers and the classes alike
    // (measured: `Xb_SettingItem.ts`, whose class order is `ColorPickerV1`, `Xb_SettingsItem`,
    // `makeSettingItems`, `RightAction`, `__Text__menuText`, … — exactly the `.ets` order).
    // The `@Styles function`s no struct owns: a top-level `@Builder function` has no owning
    // struct either, so the file-level declarations are the only style table its body can call
    // (`GLOBAL_STYLE_FUNCTION` is filled per file in `process_component_build.js`). The list is
    // read off a component because that is where `read_component_file` hangs the file's tables;
    // every component carries the same file-global entries.
    let global_styles: Vec<crate::build::ets::StyleFn> = components
        .first()
        .map(|first| {
            first
                .styles
                .iter()
                .filter(|style| style.comp.is_empty())
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let pieces = ordered_pieces(&file, components);
    for (_order, piece) in pieces {
        match piece {
            Piece::Statement(text) => {
                // The blanked remains of an `@Extend` declaration: its comment is printed above
                // the generated helper, so emitting the leftover would duplicate it.
                if is_extend_leftover(text) {
                    continue;
                }
                // Every top-level statement keeps its written position here as well — the
                // helper-only route merges statements, `@Builder` and `@Extend` by source
                // offset and nothing is moved afterwards.
                items.push(text.to_string());
            }
            Piece::Builder(builder) => items.push(
                crate::build::stage::process_ui_syntax::emit_builder(
                    builder,
                    &file.builders,
                    &file.extends,
                    &global_styles,
                )
                .map_err(|e| format!("{}: builder 展开失败: {e}", comp.name))?,
            ),
            Piece::Extend(extend) => {
                // The comment written above the `@Extend` declaration goes above the helper the
                // reference generates for it (measured: `fixtures/comment-leading`, marker
                // `EXTEND_TOP`, whose `// EXTEND_TOP` sits directly above
                // `function __Text__loudExtend`; `fixtures/proxy-node-item` keeps a single
                // `//Item中type（节点类型）公用样式` there).
                items.push(with_extend_comment(source, extend))
            }
            Piece::Component(component) => {
                let mut text = String::new();
                emit_class(
                    &mut text,
                    component,
                    protocol_for(component, protocol),
                    &local,
                )?;
                items.push(text);
            }
        }
    }
    // @Entry pages get the reference's route-registration footer (needs project
    // metadata, which the CLI supplies through `opts.route`).
    // Every entry page in the file gets its route: a file may declare several components and
    // the entry is not necessarily the first one, so the check belongs to each component.
    if let Some(route) = &opts.route {
        // `moduleName` is `projectConfig.moduleName` — the module this CompileArkTS task
        // assembles — not the module that owns the source file: a sibling module's `@Entry`
        // page registers under the HAP's module (measured on clashbox: `xb_components` pages
        // register under `entry`). A single-file CLI lowering publishes no assembled module
        // and keeps the page's own.
        let module_name = match crate::build::compile::abc_compile::assemble_module() {
            Some(module) => module,
            None => route.module,
        };
        for component in components {
            if component.is_entry {
                // The decorator's own object (`@Entry({ routeName, storage })`) is read from
                // the source text of this component's declaration, not from the file as a
                // whole: a file may declare several entries and each carries its own.
                // The module's own build form: `compileHar` is `[module] type = "har"`
                // (`ets::context::COMPILE_HAR`); the other switches of
                // `process_module_package.js` have no hvolt counterpart (see
                // `ModulePackageForm`).
                items.push(named_route_footer(
                    ModulePackageForm::from_build(route.compile_har),
                    &component.name,
                    route.bundle,
                    module_name,
                    route.module,
                    route.page,
                    &entry_arguments(source, component.declaration_offset, &component.name),
                ));
            }
        }
    }
    // `createNavigationInit` (`process_ui_syntax.js`): a file the project's `routerMap` names
    // registers each of its global `@Builder` functions under the map's own `name`, in one
    // IIFE after every declaration the file emits.
    if let Some(page) = page_coordinate(opts) {
        let declared: Vec<&str> = file.builders.iter().map(|b| b.name.as_str()).collect();
        if let Some(init) =
            crate::build::stage::process_ui_syntax::navigation_init(&page, &declared)
        {
            items.push(init);
        }
    }
    Ok(statements_text(&items))
}

/// The `projectConfig` switches `process_module_package.js` reads when it writes the `@Entry`
/// footer.
///
/// Each switch decides one property of the object literal (`routerOrNavPathWrite`,
/// `integratedHspType`, `moduleType`, `routerBundleOrModule`):
///
/// ```text
/// pagePath      compileHar ? (byteCodeHar ? pathMessage(projectRootPath) : "__harDefaultPagePath__")
///                          : pathMessage(projectPath)
/// pageFullPath  compileHar ? "" : pathMessage(projectRootPath)
/// integratedHsp integratedHsp ? "true"
///                           : compileHar ? "__harDefaultIntegratedHspType__" : "false"
/// moduleType    compileHar ? (byteCodeHar ? "byteCodeHar" : "closedSourceHar")
///                          : compileShared ? (integratedHsp ? "integratedHsp" : "sharedHsp")
///                          : "followWithHap"
/// ```
///
/// A hvolt build reaches **one** row of this table. `compile_har` comes from the module's own
/// `[module] type = "har"` in `hvolt.toml`. The other switches have no hvolt counterpart to set
/// them, and each one needs a HAR build to be verified against the reference:
///
/// - `byteCodeHar`: a HAR whose product is byte code. hvolt's `har` module compiles sources, so
///   nothing sets it; verifying the branch needs a byte-code HAR project built by hvigor.
/// - `compileShared`: the reference sets it for a shared-package build. hvolt's `[module] type =
///   "hsp"` is the closest form but does not imply it, and no fixture builds one (0 of the 551
///   fixtures declare `type: "hsp"`/`"har"`), so the branch is unverifiable here.
/// - `integratedHsp`: no `hvolt.toml` key; needs an integrated-HSP HAR build.
/// - `dynamic` (`isDynamic()` = `uiTransformOptimization || (compileHar && byteCodeHar) ||
///   (integratedHsp && useGetCurrentBundleName)`): no hvolt project can turn any of the three on.
///
/// The rows stay expressible (and unit-tested) rather than hard-coded away, because a HAR build
/// is a supported hvolt form (`ets::context::set_compile_har`) whose footer the reference
/// already defines.
#[derive(Clone, Copy, Default)]
struct ModulePackageForm {
    /// `projectConfig.compileHar`: the module being compiled is a HAR.
    compile_har: bool,
    /// `projectConfig.byteCodeHar`: a HAR whose product is byte code (needs a HAR build).
    byte_code_har: bool,
    /// `projectConfig.compileShared`: a shared package (HSP) build.
    compile_shared: bool,
    /// `projectConfig.integratedHsp`.
    integrated_hsp: bool,
    /// `projectConfig.allowEmptyBundleName`.
    allow_empty_bundle_name: bool,
    /// `isDynamic()`: `bundleName`/`moduleName` carry the identifiers the module-info prelude
    /// binds instead of string literals.
    dynamic: bool,
}

/// `constant_define.js`'s `HAR_DEFAULT_PAGE_PATH`.
const HAR_DEFAULT_PAGE_PATH: &str = "__harDefaultPagePath__";

/// `constant_define.js`'s `HAR_DEFAULT_INTEGRATED_HSP_TYPE`.
const HAR_DEFAULT_INTEGRATED_HSP_TYPE: &str = "__harDefaultIntegratedHspType__";

/// The identifier `routerBundleOrModule` names for `bundleName` under `isDynamic()`.
const BUNDLE_NAME_IDENTIFIER: &str = "__BUNDLE_NAME__";

/// The identifier `routerBundleOrModule` names for `moduleName` under `isDynamic()`.
const MODULE_NAME_IDENTIFIER: &str = "__MODULE_NAME__";

/// One property value of the footer object.
///
/// The reference writes a string literal, or — under `isDynamic()` — a bare identifier, which
/// the module-info prelude binds at run time (so it must not be quoted).
enum FooterValue {
    Literal(String),
    Identifier(&'static str),
}

impl FooterValue {
    /// The value as it stands in the object literal.
    fn print(&self) -> String {
        match self {
            FooterValue::Literal(text) => format!("\"{text}\""),
            FooterValue::Identifier(name) => (*name).to_string(),
        }
    }
}

impl ModulePackageForm {
    /// The form a hvolt build reaches: `compileHar` from the module's own type, every other
    /// switch at the reference's default-project value.
    fn from_build(compile_har: bool) -> Self {
        ModulePackageForm {
            compile_har,
            ..Self::default()
        }
    }

    /// `routerOrNavPathWrite(PAGE_PATH, projectPath, projectRootPath)`.
    fn page_path(&self, page: &str, page_full_path: &str) -> String {
        if !self.compile_har {
            return page.to_string();
        }
        if self.byte_code_har {
            // `byteCodeHarPagePath`: the `__harDefaultPagePath__` placeholder is only for a HAR
            // that keeps its sources; a byte-code HAR names the page relative to the root.
            return page_full_path.to_string();
        }
        HAR_DEFAULT_PAGE_PATH.to_string()
    }

    /// `routerOrNavPathWrite(PAGE_FULL_PATH, projectRootPath)`.
    fn page_full_path(&self, page_full_path: &str) -> String {
        if self.compile_har {
            return String::new();
        }
        page_full_path.to_string()
    }

    /// `integratedHspType()`.
    fn integrated_hsp(&self) -> &'static str {
        if self.integrated_hsp {
            "true"
        } else if self.compile_har {
            HAR_DEFAULT_INTEGRATED_HSP_TYPE
        } else {
            "false"
        }
    }

    /// `moduleType()`.
    fn module_type(&self) -> &'static str {
        if self.compile_har {
            return if self.byte_code_har {
                "byteCodeHar"
            } else {
                "closedSourceHar"
            };
        }
        if self.compile_shared {
            return if self.integrated_hsp {
                "integratedHsp"
            } else {
                "sharedHsp"
            };
        }
        "followWithHap"
    }

    /// `routerBundleOrModule(RESOURCE_NAME_BUNDLE)`: `(!allowEmptyBundleName && bundleName) ||
    /// ""` as a literal, or the run-time identifier under `isDynamic()`.
    fn bundle(&self, bundle: &str) -> FooterValue {
        if self.dynamic {
            // The reference writes an *empty identifier* when `allowEmptyBundleName` also
            // holds, which is not printable: an empty literal is the only expressible reading
            // of it.
            return if self.allow_empty_bundle_name {
                FooterValue::Literal(String::new())
            } else {
                FooterValue::Identifier(BUNDLE_NAME_IDENTIFIER)
            };
        }
        FooterValue::Literal(if self.allow_empty_bundle_name {
            String::new()
        } else {
            bundle.to_string()
        })
    }

    /// `routerBundleOrModule(RESOURCE_NAME_MODULE)`: `moduleName || ""`, or the run-time
    /// identifier under `isDynamic()`.
    fn module(&self, module: &str) -> FooterValue {
        if self.dynamic {
            return FooterValue::Identifier(MODULE_NAME_IDENTIFIER);
        }
        FooterValue::Literal(module.to_string())
    }
}

/// The `registerNamedRoute` footer an `@Entry` page carries.
///
/// `form` is the module's build form ([`ModulePackageForm`]), `module_name` the assembled
/// module (`assemble_module`), `page_module` the one that owns the source file. The reference
/// splits the two the same way: `moduleName` comes from `projectConfig.moduleName` while
/// `pagePath`/`pageFullPath` name the file's own coordinate
/// (`process_ui_syntax.js::createRegisterNamedRoute` + `process_module_package.js::
/// routerOrNavPathWrite`, measured on clashbox where `xb_components`' pages register under
/// `entry`).
fn named_route_footer(
    form: ModulePackageForm,
    component: &str,
    bundle: &str,
    module_name: &str,
    page_module: &str,
    page: &str,
    entry: &EntryArguments,
) -> String {
    // Third argument (`__localStorage`). `@Entry({ storage: pageStorage })` hands the page the
    // expression the source wrote (`new X(undefined, {}, pageStorage)`, fixtures/
    // probe-entry-storage), and `useSharedStorage` asks for the shared LocalStorage instead:
    // `new X(undefined, {}, true ? LocalStorage.getShared() : undefined)` (measured on
    // fixtures/probe-use-shared-storage, golden line 54). A page with neither keeps two
    // arguments.
    let storage = match (&entry.storage, entry.use_shared_storage) {
        (Some(expression), _) => format!(", {expression}"),
        (None, true) => ", true ? LocalStorage.getShared() : undefined".to_string(),
        (None, false) => String::new(),
    };
    // Second argument: the `let routeNameNode = …` binding the reference declares for a named
    // route, and the empty string for a page that names none.
    // The page's coordinate, built once: `pageFullPath` is the file's own
    // (`<page_module>/src/main/ets/<page>`) and `pagePath` is what `routerOrNavPathWrite` keeps
    // of it for this build form.
    let page_full_path = format!("{page_module}/src/main/ets/{page}");
    let page_path = form.page_path(page, &page_full_path);
    let page_full_path = form.page_full_path(&page_full_path);
    let call = |route: &str| {
        format!(
            "registerNamedRoute(() => new {}(undefined, {{}}{}), {}, {{ bundleName: {}, moduleName: {}, pagePath: \"{}\", pageFullPath: \"{}\", integratedHsp: \"{}\", moduleType: \"{}\" }});",
            component,
            storage,
            route,
            form.bundle(bundle).print(),
            form.module(module_name).print(),
            page_path,
            page_full_path,
            form.integrated_hsp(),
            form.module_type()
        )
    };
    // `process_ui_syntax.js::assignRouteNameAndStorage` writes the route name as a `let` in the
    // argument object's own scope, so the reference wraps the footer in a block whenever the
    // decorator takes an object (`generateLoadDocumentEntrance` builds `createBlock([…])` for
    // that path) and emits the bare statement for a plain `@Entry` (fixtures/accessor-pair,
    // whose golden tail is one `registerNamedRoute(…)` line with no braces). An object with no
    // property at all still wraps (`@Entry({})`, measured on probe-entry-object-empty).
    if !entry.object {
        return call("\"\"");
    }
    let Some(route_name) = &entry.route_name else {
        return format!("{{ {} }}", call("\"\""));
    };
    let named = call("routeNameNode");
    // A named route alone keeps one statement (probe-route-name golden). With a LocalStorage as
    // well the reference guards the name and repeats the call in the `else`
    // (`judgeRouteNameAndStorageForObj`: `routeNameNode != undefined` picks the named call, and
    // the `else` carries the empty one; measured on probe-entry-route-storage golden).
    if entry.storage.is_none() && !entry.use_shared_storage {
        return format!("{{ let routeNameNode = {route_name}; {named} }}");
    }
    format!(
        "{{ let routeNameNode = {route_name}; if (routeNameNode != undefined) {{ {named} }} else {{ {} }} }}",
        call("\"\"")
    )
}

/// The `@Entry` decorator's argument object, read from the source text.
///
/// The reference reads the decorator's object literal and threads two of its properties into the
/// route footer: `routeName` becomes the `let routeNameNode = …` binding that
/// `registerNamedRoute` names (fixtures/probe-route-name golden: `let routeNameNode = 'home';`),
/// and `storage` becomes the page constructor's third argument (`__localStorage`,
/// fixtures/probe-entry-storage golden: `new EntryStorageProbe(undefined, {}, pageStorage)`).
/// `process_ui_syntax.js::generateLoadDocumentEntrance` + `processObjectStorage`.
#[derive(Default)]
struct EntryArguments {
    /// `@Entry({ … })`: the decorator takes an object literal, which the reference prints as a
    /// block around the footer. A bare `@Entry` keeps the single statement.
    object: bool,
    /// `routeName: <expr>` — the expression verbatim, because the reference re-emits the node
    /// the source wrote (`'home'` stays `'home'`).
    route_name: Option<String>,
    /// `storage: <expr>` — likewise verbatim.
    storage: Option<String>,
    /// `useSharedStorage: …` written with a value other than the literal `false`: the reference
    /// hands the page `LocalStorage.getShared()` whenever the flag is truthy.
    use_shared_storage: bool,
}

/// Read one component's `@Entry` decorator out of `source`.
///
/// `declaration_offset` is where the struct's declaration starts, decorators included, so the
/// window searched here cannot reach another component's decorator. The window ends at the
/// struct's own keyword, so a decorator whose arguments stretch over several lines is still
/// covered while the body below it is not.
fn entry_arguments(source: &str, declaration_offset: usize, name: &str) -> EntryArguments {
    let mut arguments = EntryArguments::default();
    if declaration_offset >= source.len() {
        return arguments;
    }
    let tail = &source[declaration_offset..];
    let end = tail
        .find(&format!("struct {}", name))
        .or_else(|| tail.find(name))
        .unwrap_or(tail.len());
    let decorators = &tail[..end];
    let Some(at) = decorators.find("@Entry") else {
        return arguments;
    };
    let after = &decorators[at + "@Entry".len()..];
    // A bare `@Entry` declares nothing: only the parenthesised form carries arguments.
    let Some(open) = after.find('(') else {
        return arguments;
    };
    if !after[..open].trim().is_empty() {
        return arguments;
    }
    let Some(close) = closing_paren(after, open + 1) else {
        return arguments;
    };
    let inner = after[open + 1..close].trim();
    let Some(body) = inner
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
    else {
        return arguments;
    };
    arguments.object = true;
    for (key, value) in object_literal_entries(body) {
        match key.as_str() {
            "routeName" => arguments.route_name = Some(value),
            "storage" => arguments.storage = Some(value),
            "useSharedStorage" => arguments.use_shared_storage = value != "false",
            _ => {}
        }
    }
    arguments
}

/// Index of the `)` that closes the `(` written at `open - 1`, or `None` when it never closes.
///
/// String literals and template literals are skipped: an argument may legitimately carry a
/// `)` (`@Entry({ storage: new LocalStorage('a)') })`).
fn closing_paren(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 1usize;
    let mut index = open;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(current) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == current {
                quote = None;
            }
            index += 1;
            continue;
        }
        match byte {
            b'\'' | b'"' | b'`' => quote = Some(byte),
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// The `key: value` pairs written at the top level of one object literal's body.
///
/// Nested objects, calls, arrays and ternaries stay inside their value: only a `,` at depth zero
/// separates two entries, and the first top-level `:` of an entry separates its key from its
/// value. An entry that is not a plain `key: value` pair is skipped.
fn object_literal_entries(body: &str) -> Vec<(String, String)> {
    let bytes = body.as_bytes();
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut start = 0usize;
    for (index, &byte) in bytes.iter().enumerate() {
        if let Some(current) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == current {
                quote = None;
            }
            continue;
        }
        match byte {
            b'\'' | b'"' | b'`' => quote = Some(byte),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b',' if depth == 0 => {
                push_entry(&body[start..index], &mut entries);
                start = index + 1;
            }
            _ => {}
        }
    }
    push_entry(&body[start..], &mut entries);
    entries
}

/// One `key: value` entry of an object literal's body, if the chunk is a plain pair.
fn push_entry(chunk: &str, entries: &mut Vec<(String, String)>) {
    let Some((key, value)) = chunk.split_once(':') else {
        return;
    };
    let key = key.trim();
    if key.is_empty()
        || !key
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
    {
        return;
    }
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    entries.push((key.to_string(), value.to_string()));
}

/// `<module>/src/main/ets/<page>.ets` — the coordinate `source_page()` carries, read from the
/// route this file is being lowered under. A file lowered without a route has none, and an
/// unnamed coordinate must not be borrowed from whichever file ran last on this thread.
fn page_coordinate(opts: &crate::build::lower::ets_transpile::TranspileOptions) -> Option<String> {
    opts.route
        .as_ref()
        .map(|route| format!("{}/src/main/ets/{}.ets", route.module, route.page))
}

/// The same expansion for the plain route, which is where a file with no struct lands.
///
/// `None` when the file declares no helper to expand — the caller then keeps its own printing.
/// A source this reader cannot parse also returns `None` rather than an error: the plain route
/// has its own parser, and a file it accepts must not be failed here.
pub(crate) fn expand_helpers_only(
    source: &str,
    kits: &std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, crate::build::stage::process_import::KitEntry>,
    >,
) -> Result<Option<String>, String> {
    let Ok(file) = read_component_file(source, &[]) else {
        return Ok(None);
    };
    if !file.components.is_empty() || (file.builders.is_empty() && file.extends.is_empty()) {
        return Ok(None);
    }
    expand_helper_file(&file, source, kits, None).map(Some)
}

/// The generated `@Extend` helper, with the comment block the declaration carried above it.
fn with_extend_comment(source: &str, extend: &crate::build::ets::ExtendFn) -> String {
    let mut text = String::new();
    // The source offset, not `order`: the latter names the widened text the parser reads, and
    // this scan reads the file as written (`ExtendFn::source_order`).
    for comment in crate::build::ets::comments::leading_comments_before(source, extend.source_order)
    {
        text.push_str(&comment);
        text.push('\n');
    }
    text.push_str(&crate::build::stage::process_ui_syntax::emit_extend(extend));
    text
}

/// Whether a line is the blanked remains of a masked declaration: nothing but spaces, and long
/// enough that it cannot be ordinary indentation.
fn is_blanked_declaration_line(line: &str) -> bool {
    // A blanked decorator alone (`@Concurrent` → eleven spaces) is not a declaration; only a
    // body's worth of blanking is, so the threshold keeps a decorated function's own comment in
    // place (measured: `fixtures/concurrent-function`).
    line.len() >= 20 && line.trim().is_empty()
}

/// Whether a top-level statement is the blanked remains of an `@Extend` declaration.
///
/// The masking pass blanks the declaration at identical offsets but leaves the comment above it,
/// and the leftover statement carries no code — only that comment and the blanked region.
fn is_extend_leftover(text: &str) -> bool {
    let mut saw_comment = false;
    let mut saw_blanked = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            saw_blanked |= is_blanked_declaration_line(line);
            continue;
        }
        let is_comment = trimmed.starts_with("//")
            || trimmed.starts_with("/*")
            || trimmed.starts_with('*')
            || trimmed.ends_with("*/");
        if !is_comment {
            return false;
        }
        saw_comment = true;
    }
    saw_comment && saw_blanked
}

/// One emitted item: a plain statement, a helper, or a class.
enum Piece<'a> {
    Statement(&'a str),
    Builder(&'a crate::build::ets::Builder),
    Extend(&'a crate::build::ets::ExtendFn),
    Component(&'a ComponentInfo),
}

fn ordered_pieces<'a>(
    file: &'a ComponentFile,
    components: &'a [ComponentInfo],
) -> Vec<(usize, Piece<'a>)> {
    let mut pieces: Vec<(usize, Piece<'a>)> = file
        .top_level_ordered
        .iter()
        .map(|(order, text)| (*order, Piece::Statement(text.as_str())))
        .chain(
            file.builders
                .iter()
                .map(|builder| (builder.order, Piece::Builder(builder))),
        )
        .chain(
            file.extends
                .iter()
                .map(|extend| (extend.order, Piece::Extend(extend))),
        )
        .chain(
            components
                .iter()
                .map(|component| (component.declaration_offset, Piece::Component(component))),
        )
        .collect();
    pieces.sort_by_key(|(order, _)| *order);
    pieces
}

/// A file that declares no struct but declares `@Builder` / `@Extend` helpers.
///
/// The reference emits each helper where its declaration stood, so the statements and the two
/// tables are merged by source offset — the same order `emit_helpers` gives a component file,
/// only here there is no class to sit between them.
fn expand_helper_file(
    file: &ComponentFile,
    source: &str,
    kits: &std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, crate::build::stage::process_import::KitEntry>,
    >,
    page: Option<&str>,
) -> Result<String, String> {
    let mut items: Vec<String> = Vec::new();
    for import in &file.imports {
        items.extend(crate::build::stage::process_import::emit_import(
            import,
            &file.value_used,
            kits,
        ));
    }
    // `@Styles` has no emitted function: every call site is inlined, so the table only marks a
    // declaration that must not be copied through.
    let pieces = ordered_pieces(file, &[]);
    for (_order, piece) in pieces {
        match piece {
            Piece::Statement(text) => {
                // The blanked remains of an `@Extend` declaration: its comment is printed above
                // the generated helper, so emitting the leftover would duplicate it.
                if is_extend_leftover(text) {
                    continue;
                }
                // `export default Home;` is an ExportAssignment and stays where the source
                // wrote it, between the classes it follows (measured: clashbox
                // `entry/src/main/ets/pages/HomePage.ts:1450`, between `class Home` and
                // `class HomeCard`; `fixtures/proxy-group-item` golden). `export { … }` and
                // `export default class Foo {}` still move to the end: the reference keeps
                // those two in source order behind every declaration (measured:
                // `fixtures/import-forms`, whose golden is `export { Area };` /
                // `export { Area as AreaAlias } from …` / `export default class Widget {}`).
                items.push(text.to_string());
            }
            Piece::Builder(builder) => items.push(
                // A file that declares no struct still sees its own `@Builder` table and its
                // `@Extend` helpers. Its `@Styles function`s are out of reach on this path: the
                // file's styles are collected per component (`ComponentFile` carries none), and
                // there is no component to read them from. Known gap, not an oversight — a
                // `.styleFn(…)` call inside a helper-only file's builder body stays a plain
                // attribute write.
                crate::build::stage::process_ui_syntax::emit_builder(
                    builder,
                    &file.builders,
                    &file.extends,
                    &[],
                )?,
            ),
            Piece::Extend(extend) => {
                // The comment written above the `@Extend` declaration goes above the helper the
                // reference generates for it (measured: `fixtures/comment-leading`, marker
                // `EXTEND_TOP`, whose `// EXTEND_TOP` sits directly above
                // `function __Text__loudExtend`; `fixtures/proxy-node-item` keeps a single
                // `//Item中type（节点类型）公用样式` there).
                items.push(with_extend_comment(source, extend))
            }
            // This path is only taken when the file declares no struct at all.
            Piece::Component(_) => {}
        }
    }
    if let Some(page) = page {
        let declared: Vec<&str> = file.builders.iter().map(|b| b.name.as_str()).collect();
        if let Some(init) = crate::build::stage::process_ui_syntax::navigation_init(page, &declared)
        {
            items.push(init);
        }
    }
    Ok(statements_text(&items))
}

/// The name a top-level `function name(...)` statement declares, if it is one.
fn function_name_of(stmt: &str) -> Option<String> {
    let text = stmt.trim_start();
    let text = text.strip_prefix("export ").unwrap_or(text).trim_start();
    let rest = text.strip_prefix("function ")?;
    let name: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
        .collect();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

/// A file that declares no struct still gets its `@Builder function` expanded: the reference
/// expands every one of them wherever it stands (`PipManager.ets`, `Xb_Menu.ets`).
#[test]
fn a_file_without_a_struct_expands_its_builder() {
    let src = "@Builder\nfunction badge(t: string) {\n  Text(t)\n}\n";
    let opts = crate::build::lower::ets_transpile::TranspileOptions {
        kit_config_dirs: &[],
        project_builders: &[],
        route: None,
    };
    let out = expand_component_file(src, &opts).expect("expand");
    assert!(
        out.contains("function badge(t: string, parent = null)"),
        "{out}"
    );
    assert!(out.contains("const __t__ = t;"), "{out}");
    assert!(!out.contains("@Builder"), "{out}");
}

/// The route decision has to send a struct-less helper file down this path: the marker is the
/// `@Builder` decorator, not the presence of a struct.
#[test]
fn the_route_sends_a_helper_only_file_here() {
    let src = "class Params {\n  t: string = ''\n}\n@Builder\nfunction pb(params: Params) {\n  Row() {\n    Text(params.t)\n  }\n}\n";
    assert!(matches!(
        crate::build::lower::ui_syntax::route::detect(src),
        crate::build::lower::ui_syntax::route::Route::V1
    ));
    let opts = crate::build::lower::ets_transpile::TranspileOptions {
        kit_config_dirs: &[],
        project_builders: &[],
        route: None,
    };
    let out = crate::build::lower::ets_transpile::transpile(src, &opts)
        .expect("transpile")
        .text();
    assert!(
        out.contains("function pb(params: Params, parent = null)"),
        "{out}"
    );
    assert!(out.contains("const __params__ = params;"), "{out}");
}

/// **P4 batch 6 — the whole file read off the typed tree.**
///
/// [`read_component_file_inner`] answers a [`ComponentFile`] from the masking pass's text: it
/// masks decorators, spells `struct` `class`, rewrites child blocks and parses the result with
/// `oxc`, so every payload is a slice of that text and every coordinate is one of its offsets.
/// This module answers the same struct from the **source** and the typed tree:
///
/// * payload text — `take_lowered` slices the source range and applies the lowering edits the
///   masking pass would have applied ([`process_ui_syntax::lower_slice`]: an
///   `@AnimatableExtend` declaration becomes the function it generates, a `@Concurrent`
///   function takes its directive, `animateTo` takes `Context.`, a worker URL loses `.ts`, a
///   `stateStyles` block becomes object literals), then `take_with_comments` trims and
///   reindents it exactly as the masked reader did;
/// * coordinates — source byte offsets, so a `{ page, line, col }` object names the line the
///   file writes rather than the line the masking pass produced;
/// * tables — the ones [`typed_tables`] already reads (P4 batch 2/3): the six declaration
///   tables and the five component facts.
///
/// The two text rewrites the whole-file chain ran are answered here as **source edits**: the
/// `struct` → `class` spelling and the child-block callback are facts of the tree
/// ([`Lowering`]), so P4 batch 7 applies them with the masking edits in one pass instead of
/// calling `preprocess` and `rewrite_builders_with_shifts` on each payload. The text is the one
/// the whole-file chain left in the range; the gate
/// [`super::tests::the_switched_reader_answers_the_masked_reader`] holds it against the masked
/// reader field by field.
#[cfg(feature = "syntax")]
pub(crate) mod typed_file {
    use super::typed_tables;
    use crate::build::ets::children;
    use crate::build::ets_compile::Builder;
    use crate::build::stage::process_ui_syntax;
    use crate::build::stage::utils::{
        struct_builder_names, struct_method_names, take_with_comments, ComponentFile,
        ComponentInfo, FieldInfo, StructBuilderMethod,
    };
    use crate::syntax::ast::{
        Accessibility, ClassElementKind, Decorator, Item, ItemKind, LiteralValue, StatementShape,
        SyntaxTree,
    };
    use crate::syntax::generated::SyntaxKind;

    /// The decorators whose first argument names an AppStorage / LocalStorage key.
    const KEY_DECORATORS: [&str; 6] = [
        "Provide",
        "Consume",
        "StorageLink",
        "StorageProp",
        "LocalStorageLink",
        "LocalStorageProp",
    ];

    /// Read one file. `None` when the grammar cannot read it without recovery: the caller then
    /// takes the masking pass's answer, the same fallback it uses for a file `oxc` refuses.
    pub(crate) fn read(source: &str, project_builders: &[String]) -> Option<ComponentFile> {
        let tree = SyntaxTree::parse(source).ok()?;
        if !tree.errors().is_empty() {
            return None;
        }
        let tables = typed_tables::read(source)?;

        // The same four additions the masked reader makes to its `builders` table: names the
        // masking pass cannot see (another file's `@Builder`, a component of this file called
        // bare) and the built-ins. A name in this table takes a child block.
        let mut builder_names = tables.builders.clone();
        for name in project_builders {
            push_unique(&mut builder_names, name);
        }
        for name in children::imported_names(source) {
            push_unique(&mut builder_names, &name);
        }
        for name in children::declared_struct_names(source) {
            push_unique(&mut builder_names, &name);
        }
        for name in crate::build::ets_compile::builtin_component_names() {
            push_unique(&mut builder_names, name);
        }
        let mut locals = tables.locals.clone();
        for name in struct_method_names(source) {
            push_unique(&mut locals, &name);
        }
        // The names a child block hangs off: the built-ins, the `@Builder` table and the
        // struct's own builder methods, minus the keywords `(…) { … }` follows as a statement
        // (`ets/children.rs:152`). The tree cannot spell one of those as a builder statement;
        // the table is kept identical so the two readings cannot diverge on a name.
        let mut takes_children = builder_names.clone();
        for name in &locals {
            push_unique(&mut takes_children, name);
        }
        for keyword in [
            "if", "for", "while", "switch", "catch", "with", "function", "return", "else",
        ] {
            takes_children.retain(|name| name != keyword);
        }
        let lowering = Lowering::of(source, &tree, &takes_children);
        // No text was widened: the typed render emits the body itself, so the column shifts the
        // child-block rewrite publishes for `position_of` are empty for this file.
        crate::build::ets_compile::set_column_shifts(&[]);

        // A top-level `@Builder function` is emitted from this table, and the same table makes
        // the component loop skip its declaration (a second copy would be a duplicate).
        let mut top_builders: Vec<Builder> = Vec::new();
        for item in tree.body() {
            let declaration = item.declaration();
            let function = declaration.as_ref().unwrap_or(&item);
            if !matches!(
                function.kind(),
                ItemKind::Function | ItemKind::ArktsFunction
            ) {
                continue;
            }
            let Some(name) = item.name() else {
                continue;
            };
            if !builder_names.iter().any(|existing| existing == &name) {
                continue;
            }
            let start = function.start();
            let body = function
                .block_body()
                .map(|block| {
                    let (open, close) = block.span();
                    let rewritten = lowering.text(source, open + 1, close.saturating_sub(1), false);
                    let before = source
                        .get(..open)
                        .map(|prefix| prefix.bytes().filter(|&byte| byte == b'\n').count())
                        .unwrap_or(0);
                    format!("{}{rewritten}", "\n".repeat(before))
                })
                .unwrap_or_default();
            top_builders.push(Builder {
                name,
                is_export: item.kind() == ItemKind::Export,
                order: start,
                comment: crate::build::ets::comments::leading_comments_before(
                    source,
                    builder_comment_offset(source, start),
                ),
                // Each parameter keeps its declared text; a rest element and a destructuring
                // pattern name no single parameter and are dropped, exactly the two the masked
                // reader drops (`BindingIdentifier` / `AssignmentPattern` are its only arms).
                params: function
                    .parameters()
                    .filter(|parameter| !parameter.is_rest() && parameter.name().is_some())
                    .map(|parameter| lower_slice(source, parameter.span().0, parameter.span().1))
                    .collect(),
                body,
            });
        }

        let mut imports: Vec<String> = Vec::new();
        let mut top_level: Vec<String> = Vec::new();
        let mut top_level_ordered: Vec<(usize, String)> = Vec::new();
        for directive in tree.directives() {
            let (start, end) = directive.span();
            let text = lower_slice(source, start, end);
            top_level.push(text.clone());
            top_level_ordered.push((0, text));
        }
        let mut components: Vec<ComponentInfo> = Vec::new();
        for item in tree.body() {
            let kind = item.kind();
            if kind == ItemKind::Import {
                let (start, end) = item.span();
                let text = lower_slice(source, start, end);
                // `import x = require(…)` is a `TSImportEqualsDeclaration` on the `oxc` side and
                // the reader drops it from both lists; reproduced on the spelling.
                if !is_import_equals(&text) {
                    imports.push(text);
                }
                continue;
            }
            let declaration = item.declaration();
            let inner = declaration.as_ref().unwrap_or(&item);
            let decorators: Vec<Decorator> = item.decorators().collect();
            let names: Vec<String> = decorators.iter().filter_map(Decorator::name).collect();
            if is_declared_builder(&item, inner, &names, &builder_names) {
                continue;
            }
            let callable = matches!(inner.kind(), ItemKind::Function | ItemKind::ArktsFunction);
            let last = names.last().map(String::as_str).unwrap_or_default();
            // What the masking pass replaces or blanks is not a top-level statement: an
            // `@Extend` / `@Styles` declaration is emitted from the attribute tables, and an
            // `@AnimatableExtend` declaration is emitted as the function it generates.
            // An  declaration is **not** skipped: the masking pass replaces it
            // with the function it generates, and that function is a top-level statement.
            if callable && (last == "Extend" || last == "Styles") {
                continue;
            }
            let component_kind = matches!(
                inner.kind(),
                ItemKind::Component | ItemKind::Struct | ItemKind::Class
            );
            let is_component = component_kind
                && names.iter().any(|name| {
                    name == "Component" || name == "ComponentV2" || name == "CustomDialog"
                });
            if is_component {
                components.push(component_of(
                    source,
                    &item,
                    inner,
                    &decorators,
                    &tables,
                    &lowering,
                    &top_level,
                    &top_builders,
                ));
                continue;
            }
            let (start, text) = top_level_statement(
                source,
                &item,
                &decorators,
                last == "AnimatableExtend",
                &lowering,
            );
            top_level.push(text.clone());
            top_level_ordered.push((start, text));
        }
        // Statements written after the final struct belong to the file: the last component
        // carries them, exactly as the masked reader gives them to its last component.
        top_level.retain(|statement| {
            super::function_name_of(statement)
                .is_none_or(|name| !builder_names.iter().any(|existing| existing == &name))
        });
        if let Some(last) = components.last_mut() {
            last.top_level = top_level.clone();
        }
        let value_used = crate::build::lower::ets2aim::build::value_used_names_typed(&tree);
        Some(ComponentFile {
            value_used,
            imports,
            components,
            top_level_ordered,
            builders: top_builders,
            extends: tables.extends.clone(),
            animatable_extends: {
                process_ui_syntax::set_animatable_extends(&tables.animatable_extends);
                tables.animatable_extends.clone()
            },
        })
    }

    /// One text edit on the source: replace the bytes `[from, to)` with `text`.
    ///
    /// An insertion is `from == to`; [`crate::build::ets_assemble::apply_replacements`] applies a
    /// list sorted by `from`, and its sort is stable, so two edits pushed at one offset keep
    /// their order (the callback's `)` before a moved chain).
    type Edit = (usize, usize, String);

    /// The two rewrites the whole-file chain ran, measured on the source once per file.
    ///
    /// `preprocess` (`ets/preprocess.rs:16`) spells `struct` `class`;
    /// `rewrite_builders_with_shifts` (`ets/children.rs:142`, behind `ets/arkui.rs:11`'s chain
    /// move) turns `Foo(…) { … }` into `Foo(…, () => { … })`. Both are facts the typed tree
    /// already holds — the declaration keyword is a `STRUCT_KW` token, a child construction is a
    /// `builder_statement` — so P4 batch 7 answers them as source ranges instead of running two
    /// text scans over each payload.
    struct Lowering {
        /// `struct` → `class`, one edit per keyword. The replacement is one byte shorter.
        spellings: Vec<Edit>,
        /// The child-block callback, and the chain move in front of it where the source writes
        /// one (`Row().width(1) { … }` is not TypeScript; the block moves behind the chain).
        child_blocks: Vec<Edit>,
    }

    /// One declaration's text as the expansion writes it: the masking pass' edits over its range,
    /// the child-block arrows the typed tree spells, and (with `spell_struct`) the `struct` ->
    /// `class` spelling.
    ///
    /// A reader that builds a declaration itself (`aim_expand::plain_declaration_class`) takes its
    /// payload from here: `lower_slice` alone answers no child-block edit, because those edits are
    /// measured over the whole file by [`Lowering`], not by the masking pass.
    pub(crate) fn declaration_text(
        source: &str,
        tree: &SyntaxTree,
        start: usize,
        end: usize,
    ) -> Option<String> {
        let tables = typed_tables::read(source)?;
        let mut builder_names = tables.builders.clone();
        for name in children::imported_names(source) {
            push_unique(&mut builder_names, &name);
        }
        for name in children::declared_struct_names(source) {
            push_unique(&mut builder_names, &name);
        }
        for name in crate::build::ets_compile::builtin_component_names() {
            push_unique(&mut builder_names, name);
        }
        let mut takes_children = builder_names;
        for name in &tables.locals {
            push_unique(&mut takes_children, name);
        }
        for name in struct_method_names(source) {
            push_unique(&mut takes_children, &name);
        }
        for keyword in [
            "if", "for", "while", "switch", "catch", "with", "function", "return", "else",
        ] {
            takes_children.retain(|name| name != keyword);
        }
        Some(Lowering::of(source, tree, &takes_children).text(source, start, end, true))
    }

    impl Lowering {
        /// Measure every edit the file's payloads can need, in source coordinates.
        ///
        /// `takes_children` is the table the text rewrite consulted — the built-ins, the
        /// `@Builder` names and the struct's own builder methods ([`read`] builds it) — and the
        /// tree supplies the rest: which calls carry a child block, where the block starts and
        /// ends, and where the argument list's `)` sits.
        fn of(source: &str, tree: &SyntaxTree, takes_children: &[String]) -> Lowering {
            let mut spellings: Vec<Edit> = Vec::new();
            for element in tree.root_node().descendants_with_tokens() {
                let Some(token) = element.into_token() else {
                    continue;
                };
                if token.kind() != SyntaxKind::STRUCT_KW {
                    continue;
                }
                let start = u32::from(token.text_range().start()) as usize;
                let end = u32::from(token.text_range().end()) as usize;
                spellings.push((start, end, "class".to_string()));
            }
            let mut child_blocks: Vec<Edit> = Vec::new();
            for item in tree.statement_items() {
                let Some(StatementShape::Builder(statement)) = item.statement_shape() else {
                    continue;
                };
                let Some(block) = statement.block() else {
                    continue;
                };
                let Some(arguments) =
                    crate::syntax::ast::child_of_kind(item.raw_node(), &[SyntaxKind::ARGUMENTS])
                else {
                    continue;
                };
                let (open, close) = crate::syntax::ast::content_span(&arguments);
                let (block_start, block_end) = block.span();
                if close <= open || close > block_start || block_end > source.len() {
                    continue;
                }
                let name = statement.name().unwrap_or_default();
                // The chain move triggers on the capitalised spelling alone (`arkui.rs:19`), the
                // callback needs the name in the table (`children.rs:145-151`).
                let capitalised = name
                    .chars()
                    .next()
                    .is_some_and(|first| first.is_ascii_uppercase());
                let takes = takes_children.iter().any(|known| known == &name);
                if !capitalised && !takes {
                    continue;
                }
                let mut moved: Option<String> = None;
                if capitalised {
                    // `rewrite_chain_blocks_line` (`arkui.rs:60-92`) rewrites every capitalised
                    // construction's gap whether or not a chain sits in it: the chain (if any)
                    // moves behind the block, and an empty gap becomes one space, so `Scroll(){`
                    // reaches the parser as `Scroll() {`. `raw` is the bytes between the
                    // argument list's `)` and the block's `{` — a chain, whitespace, or nothing.
                    let raw = &source[close..block_start];
                    let chain = raw.trim_end();
                    if chain.is_empty() {
                        if raw.is_empty() {
                            child_blocks.push((close, block_start, " ".to_string()));
                        }
                    } else {
                        // `head + gap + block + chain`, with `gap` the chain's trailing
                        // whitespace (one space when it writes none).
                        let gap = &raw[chain.len()..];
                        let gap = if gap.is_empty() { " " } else { gap };
                        child_blocks.push((close, block_start, gap.to_string()));
                        moved = Some(lower_slice(source, close, block_start));
                    }
                }
                if !takes {
                    continue;
                }
                // `Foo()` loses its empty argument list and gains the callback; `Foo(a, b)`
                // keeps its arguments and gains one more (`children.rs:238-244`). Emptiness is
                // the token test: a comment between the parens is a token, whitespace is not.
                let empty = source
                    .get(open + 1..close - 1)
                    .is_some_and(|inside| inside.trim().is_empty());
                if empty {
                    child_blocks.push((open + 1, close, "() =>".to_string()));
                } else {
                    child_blocks.push((close - 1, close, ", () =>".to_string()));
                }
                child_blocks.push((block_end, block_end, ")".to_string()));
                if let Some(chain) = moved {
                    child_blocks.push((block_end, block_end, chain));
                }
            }
            Lowering {
                spellings,
                child_blocks,
            }
        }

        /// One payload's text: the masking pass' edits for the range, then every edit measured
        /// above that lies wholly inside it.
        ///
        /// This is the text the whole-file chain left in `source[start..end]`. The masking edits
        /// and these edits touch disjoint bytes, so one ordered application answers the same
        /// bytes as running the three transforms one after the other and slicing. A chain-ending
        /// block is the one replacement that subsumes masking edits (the chain's own call-site
        /// rewrites), which is why its text is taken through
        /// [`process_ui_syntax::lower_slice`] rather than from the source.
        fn text(&self, source: &str, start: usize, end: usize, spell_struct: bool) -> String {
            let start = start.min(source.len());
            let end = end.min(source.len()).max(start);
            let mut edits = process_ui_syntax::lower_slice_edits(source, start, end);
            let inside = |from: &usize, to: &usize| *from >= start && *to <= end;
            let mut typed: Vec<Edit> = self
                .child_blocks
                .iter()
                .filter(|(from, to, _)| inside(from, to))
                .map(|(from, to, text)| (from - start, to - start, text.clone()))
                .collect();
            if spell_struct {
                typed.extend(
                    self.spellings
                        .iter()
                        .filter(|(from, to, _)| inside(from, to))
                        .map(|(from, to, text)| (from - start, to - start, text.clone())),
                );
            }
            edits.extend(typed);
            crate::build::ets_assemble::apply_replacements(&source[start..end], &edits)
        }
    }

    /// One component declaration's [`ComponentInfo`], with every member read off the tree.
    #[allow(clippy::too_many_arguments)]
    fn component_of(
        source: &str,
        item: &Item,
        declaration: &Item,
        decorators: &[Decorator],
        tables: &typed_tables::Tables,
        lowering: &Lowering,
        top_level: &[String],
        top_builders: &[Builder],
    ) -> ComponentInfo {
        let names: Vec<String> = decorators.iter().filter_map(Decorator::name).collect();
        let name = declaration.name().unwrap_or_default();
        let name_start = declared_name_start(declaration).unwrap_or_else(|| item.start());
        let declaration_offset = decorators
            .first()
            .map_or_else(|| item.start(), Decorator::start);
        let mut fields: Vec<FieldInfo> = Vec::new();
        let mut methods: Vec<String> = Vec::new();
        let mut method_offsets: Vec<usize> = Vec::new();
        let mut computed: Vec<String> = Vec::new();
        let mut has_monitor = false;
        let mut struct_builder_methods: Vec<StructBuilderMethod> = Vec::new();
        let mut build_body: Option<String> = None;
        let mut build_comment: Vec<String> = Vec::new();
        let mut build_body_line: usize = 0;
        let mut build_offset: usize = usize::MAX;
        let mut build_position = None;
        for element in declaration.members() {
            let kind = element.class_element_kind();
            if matches!(
                kind,
                ClassElementKind::Method
                    | ClassElementKind::Getter
                    | ClassElementKind::Setter
                    | ClassElementKind::Constructor
            ) {
                let Some(member_name) = element.name() else {
                    continue;
                };
                let member_decorators: Vec<Decorator> = element.decorators().collect();
                let member_names: Vec<String> = member_decorators
                    .iter()
                    .filter_map(Decorator::name)
                    .collect();
                if member_name == "build" {
                    let name_span = element.name_span().unwrap_or_else(|| element.span());
                    build_offset = name_span.0;
                    build_position = Some(crate::build::compile::ets_source_map::line_column(
                        source,
                        name_span.0,
                    ));
                    build_comment = crate::build::ets::comments::leading_comments_before(
                        source,
                        element.span_with_decorators().0,
                    );
                    if let Some(block) = element.block_body() {
                        let (open, close) = block.span();
                        let rewritten =
                            lowering.text(source, open + 1, close.saturating_sub(1), false);
                        build_body = Some(rewritten);
                        build_body_line =
                            source[..open.min(source.len())].matches('\n').count() + 1;
                    }
                    continue;
                }
                if member_names
                    .iter()
                    .any(|name| name == "Builder" || name == "LocalBuilder")
                {
                    let signature = element
                        .block_body()
                        .map(|block| {
                            let from = member_decorators
                                .last()
                                .map_or_else(|| element.span().0, |decorator| decorator.span().1);
                            source
                                .get(from.min(source.len())..block.span().0.min(source.len()))
                                .unwrap_or("")
                                .trim()
                                .trim_end_matches('{')
                                .trim()
                                .to_string()
                        })
                        .unwrap_or_default();
                    let body = element
                        .block_body()
                        .map(|block| {
                            let (open, close) = block.span();
                            lowering.text(source, open + 1, close.saturating_sub(1), false)
                        })
                        .unwrap_or_default();
                    struct_builder_methods.push(StructBuilderMethod {
                        signature,
                        body,
                        body_line: element.block_body().map_or(0, |block| {
                            crate::build::stage::utils::body_start_line(source, block.span().0)
                        }),
                        offset: element.span_with_decorators().0,
                        comment: crate::build::ets::comments::leading_comments_before(
                            source,
                            element.span_with_decorators().0,
                        ),
                    });
                    continue;
                }
                // A member `@Extend` / `@Styles` declaration is emitted from the attribute
                // tables; the masked reader never sees it in `methods` either.
                if member_names
                    .iter()
                    .any(|name| name == "Extend" || name == "Styles")
                {
                    continue;
                }
                for name in &member_names {
                    match name.as_str() {
                        "Computed" => computed.push(member_name.clone()),
                        "Monitor" | "SyncMonitor" => has_monitor = true,
                        _ => {}
                    }
                }
                method_offsets.push(element.span_with_decorators().0);
                let (start, end) = element.aim_span_with_decorators();
                methods.push(take_lowered_member(source, start, end, lowering));
                continue;
            }
            if kind != ClassElementKind::Field || element.name().is_none() || element.is_computed()
            {
                continue;
            }
            fields.push(field_of(source, &element));
        }
        let visible_styles: Vec<crate::build::ets::StyleFn> = {
            let mut styles: Vec<crate::build::ets::StyleFn> = tables
                .styles
                .iter()
                .filter(|decl| decl.comp == name && decl.params_text.is_empty())
                .cloned()
                .collect();
            styles.extend(
                tables
                    .styles
                    .iter()
                    .filter(|decl| decl.comp.is_empty() && decl.params_text.is_empty())
                    .cloned(),
            );
            styles
        };
        let facts = tables.components.iter().find(|facts| facts.name == name);
        let (is_entry, is_dialog, is_v2, is_reusable) = match facts {
            Some(facts) => (
                facts.is_entry,
                facts.is_dialog,
                facts.is_v2,
                facts.is_reusable,
            ),
            None => (
                names.iter().any(|name| name == "Entry"),
                names.iter().any(|name| name == "CustomDialog"),
                names
                    .iter()
                    .any(|name| crate::build::stage::utils::V2_DECORATORS.contains(&name.as_str())),
                names.iter().any(|name| name == "Reusable"),
            ),
        };
        ComponentInfo {
            name: name.clone(),
            declaration: crate::build::compile::ets_source_map::line_column(source, name_start),
            declaration_offset,
            build_position,
            is_entry,
            is_dialog,
            is_v2,
            is_reusable,
            freeze_when_inactive:
                crate::build::stage::process_component_class::freeze_when_inactive_option(
                    source, &name,
                ),
            mem_opt_strategy: crate::build::stage::process_component_class::reuse_mem_opt_option(
                source, &name,
            ),
            is_exported: is_exported(item, source),
            struct_builders: {
                let mut names = struct_builder_names(source);
                for field in &fields {
                    if field.has("BuilderParam") && !names.contains(&field.name) {
                        names.push(field.name.clone());
                    }
                }
                names
            },
            fields,
            computed,
            has_monitor,
            top_level: top_level.to_vec(),
            methods,
            method_offsets,
            build_offset,
            build_body,
            build_comment,
            build_body_line,
            builders: top_builders.to_vec(),
            struct_builder_methods,
            extends: tables.extends.clone(),
            styles: visible_styles,
            #[cfg(feature = "syntax")]
            typed_render: None,
        }
    }

    /// One field's [`FieldInfo`], with coordinates in **source** bytes and the key argument's
    /// span kept for the printer's quote style.
    fn field_of(source: &str, element: &crate::syntax::ast::Member) -> FieldInfo {
        let decorators: Vec<Decorator> = element.decorators().collect();
        let (name_start, _name_end) = element.name_span().unwrap_or_else(|| element.span());
        let name = element.name().unwrap_or_default();
        let decorator_name_list: Vec<String> =
            decorators.iter().filter_map(Decorator::name).collect();
        let decorator_texts: Vec<String> = decorators
            .iter()
            .filter(|decorator| decorator.name().as_deref() != Some("Require"))
            .map(|decorator| {
                let (start, end) = decorator.span();
                source
                    .get(start..end)
                    .unwrap_or("")
                    .trim()
                    .replace('\n', " ")
            })
            .collect();
        let key_argument = decorators
            .iter()
            .find(|decorator| {
                decorator
                    .name()
                    .is_some_and(|name| KEY_DECORATORS.contains(&name.as_str()))
            })
            .and_then(|decorator| decorator.arguments().into_iter().next());
        let (key_expr, key_value, key_span) = match key_argument {
            Some(argument) => {
                let (start, end) = argument.span();
                (
                    Some(argument.text().trim().to_string()),
                    literal_string(&argument),
                    Some((start, end)),
                )
            }
            None => (None, None, None),
        };
        let watch_method = decorators
            .iter()
            .rev()
            .find(|decorator| decorator.name().as_deref() == Some("Watch"))
            .and_then(|decorator| decorator.arguments().into_iter().next())
            .and_then(|argument| literal_string(&argument));
        let comment_at = element
            .decorators()
            .next()
            .map_or_else(|| element.span().0, |decorator| decorator.start());
        let mut comment = crate::build::ets::comments::leading_comments_before(source, comment_at);
        if let Some(last) = decorators.last() {
            let start = last.span().1.min(source.len());
            let end = element
                .name_span()
                .map_or_else(|| element.span().0, |span| span.0)
                .min(source.len());
            if start <= end {
                let between = &source[start..end];
                for token in crate::build::lex::tokenize(between) {
                    if token.kind == crate::build::lex::Kind::Comment {
                        comment.push(between[token.start..token.end].to_string());
                    }
                }
            }
        }
        let trailing_comment = {
            let start = element.aim_span().1.min(source.len());
            let end = source[start..]
                .find('\n')
                .map_or(source.len(), |offset| start + offset);
            let mut found = Vec::new();
            for token in crate::build::lex::tokenize(&source[start..end]) {
                if token.kind == crate::build::lex::Kind::Comment {
                    found.push(source[start + token.start..start + token.end].to_string());
                }
            }
            found
        };
        let comment_column = {
            let at = comment_at.min(source.len());
            let line = source[..at].rfind('\n').map_or(0, |previous| previous + 1);
            at - line
        };
        FieldInfo {
            comment_indent: comment_column,
            name,
            position: crate::build::compile::ets_source_map::line_column(source, name_start),
            offset: name_start,
            is_readonly: element.is_readonly(),
            is_static: element.is_static(),
            comment,
            trailing_comment,
            accessibility: element.accessibility().map(|value| {
                match value {
                    Accessibility::Private => "private",
                    Accessibility::Protected => "protected",
                    Accessibility::Public => "public",
                }
                .to_string()
            }),
            watch_method,
            decorators: decorator_name_list,
            decorator_texts,
            key_expr,
            key_value,
            key_span,
            type_text: element.type_annotation_span().map(|(start, end)| {
                let text = source.get(start..end).unwrap_or("").trim();
                text.strip_prefix(':')
                    .map(|text| text.trim().to_string())
                    .unwrap_or_else(|| text.to_string())
            }),
            initial: element.initializer().map(|value| value.text()),
            is_optional: element.is_optional(),
        }
    }

    /// A top-level statement the reader carries, as `(source offset, text)`.
    fn top_level_statement(
        source: &str,
        item: &Item,
        decorators: &[Decorator],
        animatable: bool,
        lowering: &Lowering,
    ) -> (usize, String) {
        let (start, end) = item.span();
        let start = decorators
            .first()
            .map_or(start, |decorator| decorator.start().min(start));
        // A re-export (`export { X } from '…'`) is printed bare: the reference drops a comment
        // written above it while a declaration keeps its own.
        let re_export = item.kind() == ItemKind::Export
            && item.declaration().is_none()
            && item.text().contains(" from ");
        let text = if re_export {
            lower_slice(source, start, end)
        } else {
            take_lowered_top(source, start, end, lowering)
        };
        // An `@AnimatableExtend` declaration becomes the function it generates, and the masked
        // reader's statement starts at that function (`oxc`'s span). A blanked decorator written
        // in front of it is whitespace the span does not reach, so the lowered text starts at
        // its first token — unless a comment was written above, which the reader does carry.
        let text = {
            let with_comments = crate::build::lex::with_leading_comments(source, start, end);
            let from = end.saturating_sub(with_comments.len());
            if from < start {
                text
            } else if animatable {
                lower_slice(source, start, end).trim_start().to_string()
            } else {
                text
            }
        };
        (start, text.trim_end().to_string())
    }

    /// Whether this item is a top-level `@Builder` / `@LocalBuilder` function the table emits.
    fn is_declared_builder(
        item: &Item,
        declaration: &Item,
        names: &[String],
        builder_names: &[String],
    ) -> bool {
        if !matches!(
            declaration.kind(),
            ItemKind::Function | ItemKind::ArktsFunction
        ) {
            return false;
        }
        let Some(name) = item.name() else {
            return false;
        };
        // The masked reader's test is the **table**: a declaration whose name is in
        // `builder_names` is emitted from the builder table and must not stay in `top_level`.
        let _ = names;
        builder_names.iter().any(|existing| existing == &name)
    }

    /// The lowering text of `source[start..end]` — the masking pass' edits for that range.
    fn lower_slice(source: &str, start: usize, end: usize) -> String {
        process_ui_syntax::lower_slice(source, start, end)
    }

    /// A literal string argument's cooked value, when the argument is one.
    fn literal_string(expression: &crate::syntax::ast::Expr) -> Option<String> {
        match expression.literal()? {
            LiteralValue::String(value) => Some(value),
            _ => None,
        }
    }

    /// The byte offset of the name token a `struct` / `class` declaration writes.
    fn declared_name_start(item: &Item) -> Option<usize> {
        let mut after_keyword = false;
        for element in item.raw_node().descendants_with_tokens() {
            let rowan::NodeOrToken::Token(token) = element else {
                continue;
            };
            if after_keyword {
                if matches!(
                    token.kind(),
                    crate::syntax::generated::SyntaxKind::IDENTIFIER
                        | crate::syntax::generated::SyntaxKind::TYPE_IDENTIFIER
                ) {
                    return Some(u32::from(token.text_range().start()) as usize);
                }
                continue;
            }
            if matches!(token.text(), "struct" | "class") {
                after_keyword = true;
            }
        }
        None
    }

    /// Whether the item sits behind an `export` wrapper (`Info::kind` already answers `Export`
    /// when the wrapper is the item; a declaration carried by the wrapper has it as a parent).
    fn is_exported(item: &Item, source: &str) -> bool {
        if item.kind() == ItemKind::Export {
            return true;
        }
        let Some(name_start) = declared_name_start(item) else {
            return false;
        };
        // Walk back from the declaration's name over its `struct` / `class` keyword and its
        // decorator run (`@Name`, `@Name(…)`): the grammar keeps `export` in front of that run
        // (`@Component export struct Card`), so the keyword is the answer.
        let tokens: Vec<_> = crate::build::lex::tokenize(&source[..name_start.min(source.len())])
            .into_iter()
            .filter(|token| token.kind != crate::build::lex::Kind::Comment)
            .collect();
        let mut index = tokens.len();
        let mut depth = 0i32;
        while index > 0 {
            index -= 1;
            let token = &tokens[index];
            if depth > 0 {
                if token.is_punct(')') {
                    depth += 1;
                } else if token.is_punct('(') {
                    depth -= 1;
                }
                continue;
            }
            if token.is_punct(')') {
                depth += 1;
                continue;
            }
            if token.kind == crate::build::lex::Kind::Ident {
                match token.text {
                    "export" => return true,
                    "default" | "struct" | "class" => continue,
                    _ => {
                        // A decorator's own name, written after `@`.
                        if index > 0 && tokens[index - 1].is_punct('@') {
                            index -= 1;
                            continue;
                        }
                        return false;
                    }
                }
            } else {
                return false;
            }
        }
        false
    }

    /// `take_lowered` for a **member**: the lowered text carries the child-block callbacks
    /// before the comments and the printer indentation are applied, the order the masked reader
    /// ran them in.
    ///
    /// The masked reader had to wrap a member in a `class { … }` body before the text rewrite so
    /// the member's own signature was not read as a child construction; the tree already says a
    /// member is a member, so the wrapper is gone (P4 batch 7).
    fn take_lowered_member(source: &str, start: usize, end: usize, lowering: &Lowering) -> String {
        let end = end.min(source.len());
        let start = start.min(end);
        let lowered = lowering.text(source, start, end, false);
        let with_comments = crate::build::lex::with_leading_comments(source, start, end);
        let from = end.saturating_sub(with_comments.len());
        let line_start = source[..from]
            .rfind('\n')
            .map_or(0, |previous| previous + 1);
        let mut combined = String::with_capacity(start - line_start + lowered.len());
        combined.push_str(&source[line_start..start]);
        combined.push_str(&lowered);
        take_with_comments(&combined, start - line_start, combined.len())
    }

    /// `take_lowered` for a **top-level statement**.
    ///
    /// The statement is emitted and re-parsed as TypeScript, so it carries the `class` spelling
    /// and the child-block callbacks the whole-file chain left in it — both are edits
    /// [`Lowering`] measured on the tree, and neither can be skipped on this path.
    fn take_lowered_top(source: &str, start: usize, end: usize, lowering: &Lowering) -> String {
        let end = end.min(source.len());
        let start = start.min(end);
        let rewritten = lowering.text(source, start, end, true);
        let with_comments = crate::build::lex::with_leading_comments(source, start, end);
        let from = end.saturating_sub(with_comments.len());
        let line_start = source[..from]
            .rfind('\n')
            .map_or(0, |previous| previous + 1);
        let mut combined = String::with_capacity(start - line_start + rewritten.len());
        combined.push_str(&source[line_start..start]);
        combined.push_str(&rewritten);
        take_with_comments(&combined, start - line_start, combined.len())
    }

    /// `import x = require(…)` on its spelling — the one import the reader drops on both lists.
    fn is_import_equals(text: &str) -> bool {
        text.trim_start().starts_with("import") && text.contains("= require")
    }

    fn push_unique(names: &mut Vec<String>, name: &str) {
        if !names.iter().any(|existing| existing == name) {
            names.push(name.to_string());
        }
    }

    /// Where the comment block above a builder declaration starts.
    ///
    /// The comment sits above the `@Builder` decorator, not above `function`, so the scan starts
    /// at the decorator when one is written (`@Builder export function f`).
    fn builder_comment_offset(source: &str, function_start: usize) -> usize {
        let prefix = &source[..function_start.min(source.len())];
        if let Some(found) = prefix.rfind("@Builder") {
            let between = prefix[found + "@Builder".len()..].trim();
            if between.is_empty() || between == "export" {
                return found;
            }
        }
        prefix.trim_end().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::stage::utils::V2_PROTOCOL;

    fn expand(source: &str, protocol: Protocol) -> String {
        let opts = crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        expand_component_file_with(source, &opts, protocol).expect("expand")
    }

    /// A V2 struct keeps its decorated members for `ViewV2` to observe: no `_Params`
    /// interface, no `__` backstore, no accessors.
    #[test]
    fn v2_struct_keeps_its_decorated_members() {
        let out = expand(
            "@ComponentV2\nstruct Card {\n  @Param title: string = ''\n  @Local n: number = 0\n  build() {\n    Text(this.title)\n  }\n}\n",
            V2_PROTOCOL,
        );
        assert!(out.contains("class Card extends ViewV2"), "{out}");
        assert!(!out.contains("interface Card_Params"), "{out}");
        assert!(!out.contains("__title"), "{out}");
        assert!(out.contains("@Param readonly title: string;"), "{out}");
        // The lowering writes the constructor itself, so the expectation is its own spelling.
        assert!(
            crate::build::lex::flattened(&out).contains(
                "this.initParam('title', (params && 'title' in params) ? params.title : '')"
            ),
            "{out}"
        );
        assert!(
            out.contains("public resetStateVarsOnReuse(params: Object): void"),
            "{out}"
        );
        assert!(
            crate::build::lex::flattened(&out).contains("this.resetParam('title',"),
            "{out}"
        );
        assert!(!out.contains("setInitiallyProvidedValue"), "{out}");
    }

    /// A `@Reusable` V1 struct rebinds its backstores to a new element id and has no reuse
    /// reset at the project's API level.
    #[test]
    fn reusable_v1_struct_rebinds_element_ids() {
        let out = expand(
            "@Reusable\n@Component\nstruct Card {\n  @State n: number = 0\n  build() {\n    Text(`${this.n}`)\n  }\n}\n",
            V1_PROTOCOL,
        );
        assert!(out.contains("class Card extends ViewPU"), "{out}");
        assert!(
            out.contains("updateRecycleElmtId(oldElmtId, newElmtId)"),
            "{out}"
        );
        assert!(
            out.contains("this.__n.updateElmtId(oldElmtId, newElmtId);"),
            "{out}"
        );
        assert!(!out.contains("resetStateVarsOnReuse"), "{out}");
    }

    /// A decorated member is re-declared as its backstore with the modifier list the source
    /// wrote, and `private` is added only when the source wrote none.
    ///
    /// `createPropertyDeclaration` (`process_component_class.js`) re-modifies the declaration
    /// with `concatenateDecoratorsAndModifiers(void 0, getModifiers(source) || [private])`, so a
    /// `public` member stays `public` on the `__` member (measured on clashbox:
    /// `entry/components/Common/Common.ts:3364` writes `public __providerListData` for
    /// `@State public providerListData: Array<Provider>`).
    #[test]
    fn a_decorated_member_keeps_the_accessibility_the_source_wrote() {
        let out = expand(
            "@Component\nstruct Card {\n  @State public providerListData: Array<string> = []\n  @State hidden: number = 0\n  build() {\n    Text('x')\n  }\n}\n",
            V1_PROTOCOL,
        );
        assert!(
            out.contains("public __providerListData: ObservedPropertyObjectPU<Array<string>>;"),
            "{out}"
        );
        // A member written without a modifier keeps the reference's `private` default.
        assert!(
            out.contains("private __hidden: ObservedPropertySimplePU<number>;"),
            "{out}"
        );
    }

    /// A branch the source wrote inside a top-level `@Builder function` updates through the
    /// builder's `parent` fallback, while the empty `else` the compiler adds to a bare `if` —
    /// and every branch a class method runs — stay on `this`.
    ///
    /// `createIfBranchFunc` (`process_component_build.js`) writes
    /// `isBuilder ? parentConditionalExpression() : createThis()`, but the `else` that
    /// `processElseStatement` synthesises is built with a bare `createThis()` and never reads
    /// that flag (measured: clashbox `entry/components/Common/Common.ts`, where the three `if`s
    /// of `BindSheetTitleCustomBuilder` emit `(parent ? parent : this)` at `:469/533/561` and
    /// `this` at `:495/548/595`; `Tooltip.ts:27` and `:39` are the same pair).
    #[test]
    fn a_global_builder_branch_uses_the_parent_but_its_empty_else_stays_this() {
        let out = expand(
            "@Builder\nfunction badge(on: boolean) {\n  if (on) {\n    Text('a')\n  }\n}\n@Component\nstruct Card {\n  @State on: boolean = false\n  build() {\n    if (this.on) {\n      Text('b')\n    } else {\n      Text('c')\n    }\n  }\n}\n",
            V1_PROTOCOL,
        );
        let flat = crate::build::lex::flattened(&out);
        // The builder's one written branch takes the parent fallback …
        assert_eq!(
            flat.matches("(parent ? parent : this).ifElseBranchUpdateFunction")
                .count(),
            1,
            "{out}"
        );
        // … and three branches stay on `this`: the empty `else` synthesized for the builder's
        // bare `if`, plus both branches of the class method's written `if`/`else`.
        assert_eq!(
            flat.matches("this.ifElseBranchUpdateFunction").count(),
            3,
            "{out}"
        );
    }

    /// A `.mono(…)` call written inside a top-level `@Builder function` takes the file's
    /// `@Extend` helper, not a plain attribute write.
    ///
    /// `EXTEND_ATTRIBUTE` is a per-file table and a free builder function is not excluded from
    /// it (`isExtendFunctionNode`, `process_component_build.js`). `emit_builder` used to hand
    /// `build_body::emit` three empty tables, so the attribute list could not recognise the
    /// helper and fell through to `Text.mono(…)` (measured: `@mcui/mccharts`
    /// `pageView/Tooltip.ts`, whose `globalBuilder` calls the file's `@Extend(Text) fancy` and
    /// whose reference emits `__Text__fancy($$.tooltipInfo);`).
    #[test]
    fn a_global_builder_expands_a_file_extend() {
        let out = expand(
            "@Extend(Text)\nfunction mono(size: number) {\n  .fontFamily('mono')\n}\n@Builder\nfunction badge(t: string) {\n  Text(t)\n    .mono(12)\n}\n@Component\nstruct Card {\n  build() {\n    Text('x')\n  }\n}\n",
            V1_PROTOCOL,
        );
        assert!(
            crate::build::lex::flattened(&out).contains("__Text__mono(12);"),
            "{out}"
        );
        assert!(!out.contains("Text.mono("), "{out}");
    }

    /// A `.animation(…)` written inside a `@Styles` body opens and closes a context of its own:
    /// the open goes above the body's writes, the close at the attribute's own position, and the
    /// enclosing component's chain is not consulted.
    ///
    /// `traverseStateStylesAttr` hands the body to `bindComponentAttr` a second time
    /// (`process_component_build.js`), which is why the call site's own attributes stay outside
    /// the context (measured: clashbox `entry/components/Common/Common.ts:699-703`, where
    /// `Column.alignItems(…)` precedes the open and the body's `padding` sits inside it).
    #[test]
    fn a_styles_body_animation_opens_its_own_context() {
        let out = expand(
            "@Styles\nfunction cardStyle() {\n  .padding(16)\n  .animation({ duration: 100, curve: Curve.Linear })\n}\n@Component\nstruct Card {\n  build() {\n    Column()\n      .alignItems(HorizontalAlign.Start)\n      .cardStyle()\n  }\n}\n",
            V1_PROTOCOL,
        );
        let flat = crate::build::lex::flattened(&out);
        let at = |needle: &str| {
            flat.find(needle)
                .unwrap_or_else(|| panic!("{needle} in {out}"))
        };
        // The animation is not a plain attribute of the component any more.
        assert!(!flat.contains("Column.animation("), "{out}");
        let align = at("Column.alignItems(HorizontalAlign.Start);");
        let open = at("globalThis.Context.animation({ duration: 100, curve: Curve.Linear });");
        let padding = at("Column.padding(16);");
        let close = at("globalThis.Context.animation(null);");
        assert!(align < open, "{out}");
        assert!(open < padding, "{out}");
        assert!(padding < close, "{out}");
    }

    /// A read of an object-typed member handed to a method call is wrapped in
    /// `ObservedObject.GetRawObject`, and the wrap survives the binding of a `@Builder` call.
    ///
    /// `isNeedGetRawObject` (`process_component_class.js`) requires the argument's parent to be
    /// a call whose callee is a property access, which `this.titleText(this.title)` is and
    /// `this.titleText.bind(this)(…)` is not. The bound form comes from `prepare_build_body`
    /// (utils.rs), so the wrap has to run before it (measured: clashbox `Common.ts:3433`).
    #[test]
    fn a_builder_call_wraps_its_object_argument() {
        let out = expand(
            "@Component\nstruct Card {\n  @State title: string | Resource = ''\n  @Builder\n  titleText(t: string | Resource) {\n    Text(t)\n  }\n  build() {\n    this.titleText(this.title)\n  }\n}\n",
            V1_PROTOCOL,
        );
        assert!(
            crate::build::lex::flattened(&out)
                .contains("this.titleText.bind(this)(ObservedObject.GetRawObject(this.title))"),
            "{out}"
        );
    }

    /// The object-member table is keyed by **name** and accumulated across the file's structs in
    /// declaration order, so a member the reading struct declares `string` is still wrapped when
    /// an earlier struct registered that name as an object.
    ///
    /// `stateObjectCollection` (`process_component_member.js`) is filled per struct and never
    /// cleared, and `isNeedGetRawObject` asks the Set rather than the reading declaration
    /// (measured: clashbox `entry/components/Common/Common.ets`, where `Nothing`'s
    /// `@State name: Resource` makes `skipRowList`'s `@State name: string` read wrap).
    #[test]
    fn an_earlier_struct_registers_a_name_for_the_later_reads() {
        let out = expand(
            "@Component\nstruct First {\n  @State name: Resource = $r('app.string.x')\n  build() {\n    Text('a')\n  }\n}\n@Component\nstruct Second {\n  @State name: string = ''\n  @State plain: string = ''\n  build() {\n    Text('b')\n      .geometryTransition(this.name)\n      .fontColor(this.plain)\n  }\n}\n",
            V1_PROTOCOL,
        );
        let flat = crate::build::lex::flattened(&out);
        assert!(
            flat.contains("Text.geometryTransition(ObservedObject.GetRawObject(this.name));"),
            "{out}"
        );
        // A name no struct registered as an object stays as written.
        assert!(flat.contains("Text.fontColor(this.plain);"), "{out}");
    }

    /// A struct-level `@Builder` method keeps its declaration and loses its decorator: the
    /// boundary comes from the method's own decorator spans, not from a walk of the text.
    #[test]
    fn a_builder_method_signature_excludes_its_decorator() {
        let out = expand(
            "@Component\nstruct Card {\n  @Builder\n  private badge(text: string) {\n    Text(text)\n  }\n  build() {\n    Text('x')\n  }\n}\n",
            V1_PROTOCOL,
        );
        assert!(
            out.contains("private badge(text: string, parent = null)"),
            "{out}"
        );
        assert!(!out.contains("@Builder"), "{out}");
    }

    /// The import test reads the statement node: a dynamic `import(…)` is an expression, not
    /// an import declaration, so it stays among the file's top-level statements instead of
    /// disappearing from the output.
    #[test]
    fn a_dynamic_import_statement_is_not_an_import_declaration() {
        let out = expand(
            "import('./late');\n@Component\nstruct Card {\n  build() {\n    Text('x')\n  }\n}\n",
            V1_PROTOCOL,
        );
        assert!(out.contains("import('./late')"), "{out}");
    }

    /// Two `@Watch` decorators on one member: the reference calls `processWatch` for each of
    /// them and both write the same prop→watcher slot, so the last one is what the constructor
    /// declares (measured: clashbox `entry/pages/Index.ts`, `heightBp` and `widthBp`, whose
    /// `@Watch('onWindowChange') @Watch('isSecondaryChange')` pair emits
    /// `this.declareWatch("heightBp", this.isSecondaryChange);`).
    #[test]
    fn the_last_watch_decorator_names_the_watcher() {
        let out = expand(
            "@Component\nstruct Card {\n  @StorageLink('heightBp') @Watch('onWindowChange') @Watch('isSecondaryChange') heightBp: string = ''\n  build() {\n    Text(this.heightBp)\n  }\n}\n",
            V1_PROTOCOL,
        );
        let flat = crate::build::lex::flattened(&out);
        assert!(
            flat.contains("this.declareWatch('heightBp', this.isSecondaryChange);"),
            "{out}"
        );
        assert!(!flat.contains("this.onWindowChange"), "{out}");
    }

    /// A helper is emitted where its declaration stood, which is a *statement* offset as far as
    /// the merge is concerned: `__Text__tail` is declared behind `export default Probe`, and the
    /// struct's eight child blocks widen the file by forty bytes — more than the twenty-two byte
    /// gap between the two — so the helper used to jump in front of the export (clashbox
    /// `More/Connect.ts`, `More/Request.ts`, `Settings/Appearance.ts`).
    #[test]
    fn an_extend_helper_after_an_export_default_stays_behind_it() {
        let out = expand(
            "@Entry\n@Component\nstruct Probe {\n  build() {\n    Column() {\n      Text('a')\n      Row() {\n        Text('b')\n      }\n      Column() {\n        Text('c')\n      }\n      Row() {\n        Text('d')\n      }\n      Column() {\n        Text('e')\n      }\n      Row() {\n        Text('f')\n      }\n      Column() {\n        Text('g')\n      }\n      Row() {\n        Text('h')\n      }\n    }\n  }\n}\nexport default Probe\n\n@Extend(Text)\nfunction tail(pad: number) {\n  .padding(pad)\n}\n",
            V1_PROTOCOL,
        );
        // The statement keeps the spelling the source wrote, so the `;` is the source's.
        let export = out.find("export default Probe").expect("the export");
        let helper = out
            .find("function __Text__tail(pad: number): void {")
            .expect("the helper");
        assert!(
            export < helper,
            "the helper is emitted where it was declared, behind the export:\n{out}"
        );
        assert!(out.contains("Text.padding(pad);"), "{out}");
    }
}

#[cfg(test)]
mod directive_tests {
    use super::*;

    /// A leading `"use shared"` directive survives the expansion, in the position the reference
    /// emits it: after the `_Params` interface, before the class
    /// (measured: `fixtures/use-shared`, 2026-11-06).
    #[test]
    fn a_leading_directive_is_kept_before_the_class() {
        let opts = crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        let out = expand_component_file_with(
            "\"use shared\"\n\n@Entry\n@Component\nstruct Shared {\n  build() {\n    Text('x')\n  }\n}\n",
            &opts,
            V1_PROTOCOL,
        )
        .expect("expand");
        // The printer owns quoting; the directive is found in its printed form.
        let out = crate::build::lex::flattened(&out);
        let directive = out.find("'use shared'").expect("directive kept");
        let interface = out
            .find("interface Shared_Params")
            .expect("params interface");
        let class = out.find("class Shared extends ViewPU").expect("class");
        assert!(interface < directive, "{out}");
        assert!(directive < class, "{out}");
    }
}

#[cfg(test)]
mod named_route_tests {
    use super::*;

    /// A `@Entry` page in a module that is not the assembled one registers under the module the
    /// build assembles (`projectConfig.moduleName`), while its coordinate keeps the module that
    /// owns the source file — the reference shape measured on clashbox:
    /// `{ moduleName: "entry", pagePath: "xb_components/src/main/ets/view/Xb_Studio" }`.
    #[test]
    fn a_page_in_a_sibling_module_registers_under_the_assembled_module() {
        crate::build::compile::abc_compile::set_assemble_module("entry");
        let route = crate::build::lower::ets_transpile::RouteInfo {
            bundle: "com.example.app",
            module: "xb_components",
            page: "view/Xb_Studio",
            compile_har: false,
        };
        let opts = crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: Some(route),
        };
        let out = expand_component_file_with(
            "@Entry\n@Component\nstruct Xb_Studio {\n  build() {\n    Text('x')\n  }\n}\n",
            &opts,
            V1_PROTOCOL,
        )
        .expect("expand");
        // Both sides are normalised the same way, so quoting and layout are not the subject.
        let expected = "registerNamedRoute(() => new Xb_Studio(undefined, {}), \"\", { bundleName: \"com.example.app\", moduleName: \"entry\", pagePath: \"view/Xb_Studio\", pageFullPath: \"xb_components/src/main/ets/view/Xb_Studio\", integratedHsp: \"false\", moduleType: \"followWithHap\" });";
        assert!(
            crate::build::lex::flattened(&out).contains(&crate::build::lex::flattened(expected)),
            "{out}"
        );
    }

    /// The footer keeps the two module slots apart: `moduleName` is the assembled module,
    /// `pageFullPath` the page's own.
    #[test]
    fn the_footer_separates_the_assembled_module_from_the_page_module() {
        let footer = named_route_footer(
            ModulePackageForm::default(),
            "X",
            "b",
            "entry",
            "xb_components",
            "pages/X",
            &EntryArguments::default(),
        );
        assert!(footer.contains("moduleName: \"entry\""), "{footer}");
        assert!(footer.contains("pagePath: \"pages/X\""), "{footer}");
        assert!(
            footer.contains("pageFullPath: \"xb_components/src/main/ets/pages/X\""),
            "{footer}"
        );
    }

    /// `@Entry({ routeName })` declares the binding the call names, and the object form wraps
    /// the footer in a block (fixtures/probe-route-name golden):
    /// `{ let routeNameNode = 'home'; registerNamedRoute(…, routeNameNode, { … }); }`.
    #[test]
    fn the_footer_names_the_route_the_entry_declares() {
        let entry = EntryArguments {
            object: true,
            route_name: Some("'home'".to_string()),
            ..EntryArguments::default()
        };
        let footer = named_route_footer(
            ModulePackageForm::default(),
            "X",
            "b",
            "entry",
            "xb_components",
            "pages/X",
            &entry,
        );
        assert!(
            footer.starts_with("{ let routeNameNode = 'home'; "),
            "{footer}"
        );
        assert!(footer.ends_with("}); }"), "{footer}");
        assert!(footer.contains("), routeNameNode, {"), "{footer}");
    }

    /// `@Entry({ storage })` is the page constructor's third argument, verbatim
    /// (fixtures/probe-entry-storage golden: `new X(undefined, {}, pageStorage)`).
    #[test]
    fn the_footer_passes_the_entry_storage_to_the_constructor() {
        let entry = EntryArguments {
            object: true,
            storage: Some("pageStorage".to_string()),
            ..EntryArguments::default()
        };
        let footer = named_route_footer(
            ModulePackageForm::default(),
            "X",
            "b",
            "entry",
            "xb_components",
            "pages/X",
            &entry,
        );
        assert!(
            footer.contains("new X(undefined, {}, pageStorage)"),
            "{footer}"
        );
        // No `routeName` written: the call still names no route.
        assert!(footer.contains("), \"\", {"), "{footer}");
        // The object form still wraps, even without a binding to declare.
        assert!(footer.starts_with("{ registerNamedRoute("), "{footer}");
    }

    /// A named route written beside a LocalStorage is guarded and repeated
    /// (fixtures/probe-entry-route-storage golden):
    /// `if (routeNameNode != undefined) { …routeNameNode… } else { …""… }`.
    #[test]
    fn a_named_route_beside_a_storage_is_guarded() {
        let entry = EntryArguments {
            object: true,
            route_name: Some("'home'".to_string()),
            storage: Some("pageStorage".to_string()),
            use_shared_storage: false,
        };
        let footer = named_route_footer(
            ModulePackageForm::default(),
            "X",
            "b",
            "entry",
            "xb_components",
            "pages/X",
            &entry,
        );
        assert!(
            footer.starts_with("{ let routeNameNode = 'home'; if (routeNameNode != undefined) {"),
            "{footer}"
        );
        assert!(footer.contains("), routeNameNode, {"), "{footer}");
        assert!(footer.contains("} else { registerNamedRoute("), "{footer}");
        // Both calls carry the storage argument.
        assert_eq!(
            footer.matches("new X(undefined, {}, pageStorage)").count(),
            2
        );
    }

    /// A bare `@Entry` keeps one unbraced statement (fixtures/accessor-pair golden tail).
    #[test]
    fn a_plain_entry_keeps_one_statement() {
        let footer = named_route_footer(
            ModulePackageForm::default(),
            "X",
            "b",
            "entry",
            "xb_components",
            "pages/X",
            &EntryArguments::default(),
        );
        assert!(footer.starts_with("registerNamedRoute("), "{footer}");
        assert!(footer.contains("new X(undefined, {})"), "{footer}");
        assert!(!footer.contains("routeNameNode"), "{footer}");
    }

    /// `process_module_package.js` 的四个开关：每一行都按原文的对象字面量写。
    ///
    /// 探针：默认行（hvolt 唯一可达行）与 409 份 golden 的 footer 一致；其余四行按
    /// `routerOrNavPathWrite`/`integratedHspType`/`moduleType` 的原文取值。
    #[test]
    fn the_footer_follows_the_module_package_switches() {
        let footer = |form: ModulePackageForm| {
            named_route_footer(
                form,
                "X",
                "b",
                "entry",
                "xb_components",
                "pages/X",
                &EntryArguments::default(),
            )
        };
        // followWithHap 行：hvolt 的每个 HAP 构建都是这一行（fixtures 409 份 golden）。
        let hap = footer(ModulePackageForm::default());
        assert!(hap.contains("pagePath: \"pages/X\""), "{hap}");
        assert!(
            hap.contains("pageFullPath: \"xb_components/src/main/ets/pages/X\""),
            "{hap}"
        );
        assert!(hap.contains("integratedHsp: \"false\""), "{hap}");
        assert!(hap.contains("moduleType: \"followWithHap\""), "{hap}");
        assert!(hap.contains("bundleName: \"b\""), "{hap}");
        // closedSourceHar 行：compileHar 保留 pagePath（HAR 默认值）并清空 pageFullPath。
        let har = footer(ModulePackageForm {
            compile_har: true,
            ..Default::default()
        });
        assert!(
            har.contains("pagePath: \"__harDefaultPagePath__\""),
            "{har}"
        );
        assert!(har.contains("pageFullPath: \"\""), "{har}");
        assert!(
            har.contains("integratedHsp: \"__harDefaultIntegratedHspType__\""),
            "{har}"
        );
        assert!(har.contains("moduleType: \"closedSourceHar\""), "{har}");
        // byteCodeHar 行：pagePath 取 projectRootPath 相对路径（= pageFullPath）。
        let byte_code = footer(ModulePackageForm {
            compile_har: true,
            byte_code_har: true,
            ..Default::default()
        });
        assert!(
            byte_code.contains("pagePath: \"xb_components/src/main/ets/pages/X\""),
            "{byte_code}"
        );
        assert!(
            byte_code.contains("moduleType: \"byteCodeHar\""),
            "{byte_code}"
        );
        assert!(byte_code.contains("pageFullPath: \"\""), "{byte_code}");
        // sharedHsp / integratedHsp 行：compileShared 生效，integratedHsp 再翻两个属性。
        let shared = footer(ModulePackageForm {
            compile_shared: true,
            ..Default::default()
        });
        assert!(shared.contains("moduleType: \"sharedHsp\""), "{shared}");
        assert!(shared.contains("integratedHsp: \"false\""), "{shared}");
        let integrated = footer(ModulePackageForm {
            compile_shared: true,
            integrated_hsp: true,
            ..Default::default()
        });
        assert!(
            integrated.contains("moduleType: \"integratedHsp\""),
            "{integrated}"
        );
        assert!(
            integrated.contains("integratedHsp: \"true\""),
            "{integrated}"
        );
    }

    /// `isDynamic()` 把两个模块属性换成运行期标识符：`bundleName: __BUNDLE_NAME__`，不带引号。
    #[test]
    fn a_dynamic_footer_names_the_run_time_bundle() {
        let footer = named_route_footer(
            ModulePackageForm {
                dynamic: true,
                ..Default::default()
            },
            "X",
            "b",
            "entry",
            "xb_components",
            "pages/X",
            &EntryArguments::default(),
        );
        assert!(footer.contains("bundleName: __BUNDLE_NAME__"), "{footer}");
        assert!(footer.contains("moduleName: __MODULE_NAME__"), "{footer}");
        assert!(!footer.contains("\"__BUNDLE_NAME__\""), "{footer}");
    }
}

// ===========================================================================

// ===========================================================================
// R7C: a component file expanded into AIM statements, without staged text
// ===========================================================================
//
// This is the target route of the cross-file switch: `expand_component_file` above renders the
// file as the `.ts` text es2abc used to compile; this module builds the same statements as AIM
// nodes instead, for the writer the build already hands AIM to. The text path stays as the
// authority the in-situ gate below holds it against until the switch lands.
//
// The statement list mirrors `expand_component_file_with` one for one:
// `[finalizeConstruction 头][contextStack 头][@ReusableV2 reflect][V1 _Params 逆序][imports]`
// followed by every top-level piece in source order (statements / `@Builder` / `@Extend` /
// `@AnimatableExtend` / class), then each `@Entry` page's route footer and the navigation-init
// IIFE.
#[cfg(feature = "syntax")]
#[allow(dead_code)] // R7C 过渡：直构只由 in-situ 门禁调用，切换接生产后删除本 allow（ROWAN-R7C.md 登记）
pub(crate) mod aim_expand {
    use super::*;
    use crate::aim::node as aim;
    use crate::build::lower::ets2aim::frontend::typed_input::TypedInput;
    use crate::build::lower::ets2aim::frontend::AstInput as _;
    use crate::build::lower::ets2aim::{frames, payload};
    use crate::build::lower::ets_transpile::TranspileOptions;
    use crate::build::stage::process_component_class as class;
    use crate::build::stage::process_component_class::FileFacts;
    use crate::build::stage::process_struct_componentV2 as v2;
    use crate::build::stage::utils::{
        protocol_for, ComponentFile, ComponentInfo, FieldInfo, Protocol, V1_PROTOCOL, V2_PROTOCOL,
    };
    use crate::syntax::ast::{Expr, Item, ItemKind, Member, SyntaxTree};
    use crate::syntax::query::ui::UiViews;

    /// Expand a component file to the statements the writer takes: the AIM counterpart of
    /// [`super::expand_component_file_with`].
    pub(crate) fn expand_component_file_aim(
        source: &str,
        opts: &TranspileOptions,
        protocol: Protocol,
    ) -> Result<aim::AimFile, String> {
        // The synthetic spans start over per file: the writer's lexical-scope identity is a
        // span, and two files compared in one run must not see each other's counter.
        crate::build::lower::ets2aim::span::reset_synthetic_spans();
        // `processUISyntax`'s statement rewrites are text edits made before the expansion (a
        // bare `animateTo(…)` gains its `Context.` receiver, a worker script URL loses `.ts`,
        // a `MutableBuilder` field read gains its dispatcher). The text route applies them while
        // it masks; a direct construction that reads the source has to start from the same text.
        let edits = crate::build::stage::process_ui_syntax::call_site_rewrites(
            source,
            &crate::build::lex::tokenize(source),
        );
        let edited;
        let source = if edits.is_empty() {
            source
        } else {
            edited = crate::build::ets::sendable::apply_edits(source, edits);
            &edited
        };
        let file = read_component_file(source, opts.project_builders)?;
        if file.components.is_empty() {
            if file.builders.is_empty() && file.extends.is_empty() {
                return Err("no @Component found".to_string());
            }
            return helper_file_aim(&file, source, opts);
        }
        let tree = syntax_tree(source)?;
        let input = TypedInput::new(&tree);
        let views = UiViews::of(&tree);
        let declarations = payload::declarative_declarations(source);
        let mut local = file_facts(source);
        accumulate_object_members(&file.components, &mut local);
        #[cfg(feature = "syntax")]
        let file = attach_typed_bodies(source, file, &local);
        let components = &file.components;
        let first = &components[0];
        if let Some(route) = &opts.route {
            crate::build::ets_compile::set_source_page(&format!(
                "{}/src/main/ets/{}.ets",
                route.module, route.page
            ));
            crate::build::ets_compile::set_compile_har(route.compile_har);
        }
        let mut statements: Vec<aim::Statement> = Vec::new();
        // `checkFinalizeConstruction` + `checkContextStack` + `createReusableV2ReflectFunction`.
        statements.push(class::finalize_construction_header_aim());
        if local.present {
            statements.push(class::context_stack_header_aim());
        }
        if local.has_reusable_v2 {
            statements.push(class::reusable_v2_reflect_aim());
        }
        // Every `_Params` interface ahead of every class, in reverse declaration order; V2
        // structs have none.
        for extra in components
            .iter()
            .rev()
            .filter(|component| !protocol_for(component, protocol).v2)
        {
            statements.push(class::params_interface_aim(extra));
        }
        // Imports: the `@kit.*` expansion / `.so` rewrite as AIM where the emitter expands one,
        // the lowered import node otherwise. Both come from the same typed item.
        let kits = crate::build::stage::process_import::load_kit_configs(opts.kit_config_dirs)
            .unwrap_or_default();
        for item in tree.body() {
            if item.kind() != ItemKind::Import {
                continue;
            }
            let (start, end) = item.span();
            let line = source.get(start..end).unwrap_or_default();
            if is_import_equals(line) {
                continue;
            }
            match crate::build::stage::process_import::import_statements_aim(
                line,
                &file.value_used,
                &kits,
            ) {
                Some(imported) => statements.extend(imported),
                None => statements.push(lower_top_level(&input, source, &item)?),
            }
        }
        // The file's directive prologue travels as statements where the expansion puts them
        // (right before the first piece): the expanded text starts with the polyfills, so a
        // `"use shared"` written first in the source is an ordinary statement there
        // (`fixtures/use-shared/actual.ts`: `'use shared';` between the `_Params` interface and
        // the class).
        for directive in input.directives() {
            statements.push(aim::Statement::Expression(aim::ExpressionStatement {
                expression: aim::Expression::String(aim::StringLiteral {
                    value: directive.clone(),
                    span: crate::build::lower::ets2aim::span::synthetic_span(),
                }),
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            }));
        }
        // Every piece where its declaration stood, in source order.
        for item in tree.body() {
            let kind = item.kind();
            if kind == ItemKind::Import {
                continue;
            }
            let declaration = item.declaration();
            let inner = declaration.as_ref().unwrap_or(&item);
            let decorators: Vec<crate::syntax::ast::Decorator> = item.decorators().collect();
            let names: Vec<String> = decorators.iter().filter_map(|d| d.name()).collect();
            let first_decorator = decorators
                .first()
                .map_or_else(|| item.start(), |d| d.start());
            let callable = matches!(inner.kind(), ItemKind::Function | ItemKind::ArktsFunction);
            let last = names.last().map(String::as_str).unwrap_or_default();
            // A top-level `@Builder function`: the table emits it where it stood.
            if let Some(builder) = file.builders.iter().find(|b| b.order == inner.start()) {
                let extends = &file.extends;
                let styles: Vec<crate::build::ets::StyleFn> = first
                    .styles
                    .iter()
                    .filter(|style| style.comp.is_empty())
                    .cloned()
                    .collect();
                let built = crate::build::stage::process_ui_syntax::builder_aim(
                    builder,
                    extends,
                    &styles,
                    &declarations,
                )
                .ok_or_else(|| format!("{}: @Builder function did not construct", builder.name))?;
                statements.push(built);
                continue;
            }
            if callable && last == "Styles" {
                continue;
            }
            if callable && last == "Extend" {
                let Some(extend) = file
                    .extends
                    .iter()
                    .find(|extend| extend.source_order == first_decorator)
                    .or_else(|| {
                        file.extends
                            .iter()
                            .find(|extend| extend.name == inner.name().unwrap_or_default())
                    })
                else {
                    return Err(format!("@Extend at {first_decorator} has no table entry"));
                };
                let built =
                    crate::build::stage::process_ui_syntax::extend_aim(extend, &declarations)
                        .ok_or_else(|| format!("{}: @Extend did not construct", extend.name))?;
                statements.push(built);
                continue;
            }
            if callable && last == "AnimatableExtend" {
                statements.push(animatable_extend_statement(
                    &file.animatable_extends,
                    &declarations,
                    first_decorator,
                    inner.name().unwrap_or_default(),
                )?);
                continue;
            }
            // The generated class of a declared component.
            let component_kind = matches!(
                inner.kind(),
                ItemKind::Component | ItemKind::Struct | ItemKind::Class
            );
            // The decorator is the judge, not the reader's table: `read_component_file` also
            // lists a `class Holder` / a plain `struct`, and those are **plain classes** in the
            // expansion (minimal constructor, members as written), not `ViewPU` skeletons.
            let is_component = component_kind
                && names.iter().any(|name| {
                    name == "Component" || name == "ComponentV2" || name == "CustomDialog"
                });
            if is_component {
                let component = components
                    .iter()
                    .find(|component| component.declaration_offset == first_decorator)
                    .ok_or_else(|| format!("component at {first_decorator} has no reading"))?;
                statements.push(class_of(
                    component,
                    protocol_for(component, protocol),
                    &local,
                    source,
                    &input,
                    &tree,
                    &views,
                    &declarations,
                    inner,
                    &decorators,
                )?);
                continue;
            }
            // A `struct` without a component decorator: the reference turns it into a plain
            // class whose members are the struct's own (`class Plain { … }` — no `ViewPU`
            // base, no generated members). The typed lowering of the same members is exactly
            // that class.
            if matches!(inner.kind(), ItemKind::Struct | ItemKind::Class) {
                // A **real** component (declared with the decorator and listed by the reader)
                // takes the generated skeleton.
                if is_component {
                    if let Some(component) = components
                        .iter()
                        .find(|component| component.declaration_offset == first_decorator)
                    {
                        let class = lowered_class(source, inner, &tree, component)?;
                        statements
                            .push(aim::Statement::Declaration(aim::Declaration::Class(class)));
                        continue;
                    }
                }
                // A declaration the component reader does not list is a **plain class** in the
                // expansion: its members stay as written and only the two whole-file rewrites
                // show (the `struct` spelling becomes `class`, a UI container's child block
                // becomes a trailing arrow —
                // `fixtures/ui-struct-decorator/actual.ts`:
                // `class StructWithoutDecorator { build() { Column(() => { Text('x'); }); } }`).
                // `lower_slice` is the masking pass's own edit list over the declaration's range,
                // so this is the text the expansion would carry; the typed lowering of that
                // class is the AIM the text route parses.
                // Only a `struct`: a `class` item goes through the shared lowering
                // (`lower_top_level`), which keeps its class-level decorators and `@Sendable`
                // registration; rebuilding it from the masking slice dropped those (58
                // fixtures regressed when this branch also took classes).
                // Only a `struct`: a `class` item goes through the shared lowering
                // (`lower_top_level`), which keeps its class-level decorators and `@Sendable`
                // registration; rebuilding it from the lowered slice regressed 23 fixtures.
                let declaration_class = if inner.kind() == ItemKind::Struct {
                    plain_declaration_class(source, &item, &tree)
                } else {
                    None
                };
                if let Some(class) = declaration_class {
                    statements.push(aim::Statement::Declaration(aim::Declaration::Class(class)));
                    continue;
                }
            }
            // Everything else the article emitted as a statement. A `class` whose member body
            // holds UI syntax (a `@Builder` method's `Column() { … }`) is not a statement the
            // shared lowering reads — it answers an error — so that declaration falls back to the
            // expansion's own text for it (`fixtures/ui-builder-on-class`:
            // `class Holder { card() { Column(() => { Text('x'); }); } }`), the same rebuilt
            // declaration the plain `struct` branch above takes.
            match lower_top_level(&input, source, &item) {
                // A declaration the shared lowering could not read comes back as a
                // `PendingDeclaration` (the text emitter's kept statement); when it is one of the
                // declarations this file rebuilds, the rebuilt class is what the expansion has.
                Ok(statement) => {
                    let pending = matches!(&statement, aim::Statement::PendingDeclaration(_));
                    if pending && matches!(inner.kind(), ItemKind::Struct | ItemKind::Class) {
                        if let Some(class) = plain_declaration_class(source, &item, &tree) {
                            statements
                                .push(aim::Statement::Declaration(aim::Declaration::Class(class)));
                            continue;
                        }
                    }
                    statements.push(statement)
                }
                Err(reason) => {
                    let declaration_class =
                        if matches!(inner.kind(), ItemKind::Struct | ItemKind::Class) {
                            plain_declaration_class(source, &item, &tree)
                        } else {
                            None
                        };
                    match declaration_class {
                        Some(class) => statements
                            .push(aim::Statement::Declaration(aim::Declaration::Class(class))),
                        None => return Err(reason),
                    }
                }
            }
        }
        // `@Entry` pages: the `registerNamedRoute` footer, in component order.
        if let Some(route) = &opts.route {
            let module_name = match crate::build::compile::abc_compile::assemble_module() {
                Some(module) => module.to_string(),
                None => route.module.to_string(),
            };
            for component in components {
                if !component.is_entry {
                    continue;
                }
                let candidates = entry_decorator_candidates(source, &tree, component);
                let lookup = expression_lookup(&input, source, candidates);
                statements.push(route_footer_aim(
                    ModulePackageForm::from_build(route.compile_har),
                    &component.name,
                    route.bundle,
                    &module_name,
                    route.module,
                    route.page,
                    &entry_arguments(source, component.declaration_offset, &component.name),
                    &lookup,
                )?);
            }
        }
        // `createNavigationInit`: one IIFE after every declaration the file emits.
        if let Some(page) = page_coordinate(opts) {
            let declared: Vec<&str> = file.builders.iter().map(|b| b.name.as_str()).collect();
            if let Some(init) =
                crate::build::stage::process_ui_syntax::navigation_init_aim(&page, &declared)
            {
                statements.push(init);
            }
        }
        Ok(aim::AimFile {
            directives: Vec::new(),
            statements,
            components: Vec::new(),
            comments: input.comments(),
        })
    }

    /// The production entry (R7C): a component file's AIM constructed from `written`, the file
    /// as the caller has it. `expanded` is the staged text the same file expands to today and is
    /// read only to pick the protocol — the route marker is a decorator, which neither text
    /// rewrites.
    ///
    /// `None` when the file takes the plain route or the construction refuses; the caller keeps
    /// the staged-text path either way (the D11 degradation).
    pub(crate) fn direct_component_file(
        written: &str,
        expanded: &str,
        opts: &TranspileOptions,
    ) -> Option<aim::AimFile> {
        let protocol = match crate::build::lower::ui_syntax::route::detect(expanded) {
            crate::build::lower::ui_syntax::route::Route::None => return None,
            crate::build::lower::ui_syntax::route::Route::V1 => V1_PROTOCOL,
            crate::build::lower::ui_syntax::route::Route::V2 => V2_PROTOCOL,
        };
        match expand_component_file_aim(written, opts, protocol) {
            Ok(file) => Some(file),
            Err(reason) => {
                eprintln!("AIM: kept the staged text ({reason})");
                None
            }
        }
    }

    /// A file that declares no struct but declares `@Builder` / `@Extend` helpers.
    fn helper_file_aim(
        file: &ComponentFile,
        source: &str,
        opts: &TranspileOptions,
    ) -> Result<aim::AimFile, String> {
        let tree = syntax_tree(source)?;
        let input = TypedInput::new(&tree);
        let declarations = payload::declarative_declarations(source);
        let kits = crate::build::stage::process_import::load_kit_configs(opts.kit_config_dirs)
            .unwrap_or_default();
        let mut statements: Vec<aim::Statement> = Vec::new();
        for item in tree.body() {
            if item.kind() != ItemKind::Import {
                continue;
            }
            let (start, end) = item.span();
            let line = source.get(start..end).unwrap_or_default();
            if is_import_equals(line) {
                continue;
            }
            match crate::build::stage::process_import::import_statements_aim(
                line,
                &file.value_used,
                &kits,
            ) {
                Some(imported) => statements.extend(imported),
                None => statements.push(lower_top_level(&input, source, &item)?),
            }
        }
        for item in tree.body() {
            if item.kind() == ItemKind::Import {
                continue;
            }
            let declaration = item.declaration();
            let inner = declaration.as_ref().unwrap_or(&item);
            let decorators: Vec<crate::syntax::ast::Decorator> =
                item.decorators().chain(inner.decorators()).collect();
            let names: Vec<String> = decorators.iter().filter_map(|d| d.name()).collect();
            let first_decorator = decorators
                .first()
                .map_or_else(|| item.start(), |d| d.start());
            let callable = matches!(inner.kind(), ItemKind::Function | ItemKind::ArktsFunction);
            let last = names.last().map(String::as_str).unwrap_or_default();
            if let Some(builder) = file.builders.iter().find(|b| b.order == inner.start()) {
                let built = crate::build::stage::process_ui_syntax::builder_aim(
                    builder,
                    &file.extends,
                    &[],
                    &declarations,
                )
                .ok_or_else(|| format!("{}: @Builder function did not construct", builder.name))?;
                statements.push(built);
                continue;
            }
            if callable && last == "Styles" {
                continue;
            }
            if callable && last == "Extend" {
                let Some(extend) = file
                    .extends
                    .iter()
                    .find(|extend| extend.source_order == first_decorator)
                    .or_else(|| {
                        file.extends
                            .iter()
                            .find(|extend| extend.name == inner.name().unwrap_or_default())
                    })
                else {
                    return Err(format!("@Extend at {first_decorator} has no table entry"));
                };
                let built =
                    crate::build::stage::process_ui_syntax::extend_aim(extend, &declarations)
                        .ok_or_else(|| format!("{}: @Extend did not construct", extend.name))?;
                statements.push(built);
                continue;
            }
            if callable && last == "AnimatableExtend" {
                statements.push(animatable_extend_statement(
                    &file.animatable_extends,
                    &declarations,
                    first_decorator,
                    inner.name().unwrap_or_default(),
                )?);
                continue;
            }
            statements.push(lower_top_level(&input, source, &item)?);
        }
        if let Some(page) = page_coordinate(opts) {
            let declared: Vec<&str> = file.builders.iter().map(|b| b.name.as_str()).collect();
            if let Some(init) =
                crate::build::stage::process_ui_syntax::navigation_init_aim(&page, &declared)
            {
                statements.push(init);
            }
        }
        Ok(aim::AimFile {
            directives: Vec::new(),
            statements,
            components: Vec::new(),
            comments: input.comments(),
        })
    }

    fn syntax_tree(source: &str) -> Result<SyntaxTree, String> {
        let tree = SyntaxTree::parse(source).map_err(|error| format!("`syntax`: {error}"))?;
        if let Some(error) = tree.errors().first() {
            return Err(format!(
                "`syntax` recovered an error region at {}..{}: {}",
                u32::from(error.range().start()),
                u32::from(error.range().end()),
                error.text()
            ));
        }
        Ok(tree)
    }

    /// One top-level statement as AIM: the shared lowering, or the bytes it keeps when the
    /// statement is outside the slice (the same fallback `ets2aim::lower_file` uses).
    fn lower_top_level(
        input: &TypedInput<'_>,
        source: &str,
        item: &Item,
    ) -> Result<aim::Statement, String> {
        if let Some(statement) =
            crate::build::lower::ets2aim::frontend::lower_statement(input, source, item.clone())
        {
            return Ok(statement);
        }
        let (start, end) = item.span();
        Ok(pending_statement(
            source.get(start..end).unwrap_or_default(),
            start,
            end,
        ))
    }

    /// The `@AnimatableExtend` helper for the declaration at `start`, as the function the
    /// reference's `processAnimatableExtend` builds.
    fn animatable_extend_statement(
        animatable_extends: &[(String, String)],
        declarations: &[payload::DeclarativeDeclaration],
        start: usize,
        name: String,
    ) -> Result<aim::Statement, String> {
        let declaration = declarations
            .iter()
            .find(|declaration| {
                declaration.start == start
                    && declaration.name == name
                    && declaration
                        .decorators
                        .iter()
                        .any(|decorator| decorator == "AnimatableExtend")
            })
            .or_else(|| {
                declarations.iter().find(|declaration| {
                    declaration.name == name
                        && declaration
                            .decorators
                            .iter()
                            .any(|decorator| decorator == "AnimatableExtend")
                })
            })
            .ok_or_else(|| format!("{name}: @AnimatableExtend has no typed declaration"))?;
        let comp = animatable_extends
            .iter()
            .find(|(_comp, declared)| declared == &name)
            .map(|(comp, _declared)| comp.clone())
            .ok_or_else(|| format!("{name}: @AnimatableExtend has no component argument"))?;
        crate::build::stage::process_ui_syntax::animatable_extend_aim(declaration, &comp)
            .ok_or_else(|| format!("{name}: @AnimatableExtend did not construct"))
    }

    /// One AIM expression per written expression text, for the constructors that read the
    /// emitter's carrier texts (`FieldInfo::initial`, decorator argument texts): the same text
    /// resolved to the typed tree node it is a slice of, then lowered from that node.
    pub(crate) fn expression_lookup<'a>(
        input: &'a TypedInput<'a>,
        source: &'a str,
        candidates: Vec<(String, Expr)>,
    ) -> impl Fn(&str) -> Option<aim::Expression> + 'a {
        move |text: &str| {
            let wanted = text.trim();
            if wanted == "undefined" {
                return Some(aim::Expression::Identifier(aim::Identifier {
                    name: "undefined".to_string(),
                    span: crate::build::lower::ets2aim::span::synthetic_span(),
                }));
            }
            candidates
                .iter()
                .find(|(candidate, _)| candidate.trim() == wanted)
                .and_then(|(_, expression)| payload::expression(input, source, expression))
                .or_else(|| literal_expression(wanted))
        }
    }

    /// The expression a **written** text spells, for the carriers the emitters read back as
    /// text (`FileFacts`' decorator-argument texts: `{ freezeWhenInactive: true }` answers
    /// `true`, `{ strategy: ReusableMemOptStrategy.DEFAULT }` answers the member chain).
    ///
    /// Only spellings that are exactly one literal or one dotted identifier chain of plain
    /// names: anything else stays `None`, so a refusal is still a refusal.
    fn literal_expression(text: &str) -> Option<aim::Expression> {
        let text = text.trim();
        if text == "true" || text == "false" {
            return Some(aim::Expression::Boolean(aim::BooleanLiteral {
                value: text == "true",
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            }));
        }
        if text == "null" {
            return Some(aim::Expression::Null(aim::NullLiteral {
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            }));
        }
        if text == "undefined" {
            return Some(aim::Expression::Identifier(aim::Identifier {
                name: "undefined".to_string(),
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            }));
        }
        if let Some(quoted) = text
            .strip_prefix('\'')
            .and_then(|rest| rest.strip_suffix('\''))
        {
            return Some(aim::Expression::String(aim::StringLiteral {
                value: quoted.to_string(),
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            }));
        }
        if text.parse::<f64>().is_ok() {
            return Some(aim::Expression::Numeric(aim::NumericLiteral {
                raw: text.to_string(),
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            }));
        }
        // `A.B.C`: a member chain of plain names (`ReusableMemOptStrategy.DEFAULT`).
        let parts: Vec<&str> = text.split('.').collect();
        if parts.len() >= 2
            && parts.iter().all(|part| {
                !part.is_empty()
                    && part.chars().next().is_some_and(|first| {
                        first.is_ascii_alphabetic() || first == '_' || first == '$'
                    })
                    && part.chars().all(|character| {
                        character.is_ascii_alphanumeric() || character == '_' || character == '$'
                    })
            })
        {
            let mut expression: Option<aim::Expression> = None;
            for part in parts {
                expression = Some(match expression {
                    None => aim::Expression::Identifier(aim::Identifier {
                        name: part.to_string(),
                        span: crate::build::lower::ets2aim::span::synthetic_span(),
                    }),
                    Some(object) => aim::Expression::StaticMember(aim::StaticMemberExpression {
                        object: Box::new(object),
                        property: part.to_string(),
                        optional: false,
                        span: crate::build::lower::ets2aim::span::synthetic_span(),
                    }),
                });
            }
            return expression;
        }
        None
    }

    /// Every expression a written member carries, as `(source text, node)` pairs: its
    /// initializer and every decorator argument.
    fn member_expression_candidates(member: &Member, source: &str) -> Vec<(String, Expr)> {
        let mut out: Vec<(String, Expr)> = Vec::new();
        let mut push = |expression: Expr| {
            let (start, end) = expression.span();
            if let Some(text) = source.get(start..end) {
                out.push((text.to_string(), expression));
            }
        };
        if let Some(initializer) = member.initializer() {
            push(initializer);
        }
        for decorator in member.decorators() {
            for argument in decorator.arguments() {
                push(argument);
            }
        }
        out
    }

    /// The same for one struct's own decorators (`@Component({ freezeWhenInactive: … })`).
    fn declaration_expression_candidates(
        decorators: &[crate::syntax::ast::Decorator],
        source: &str,
    ) -> Vec<(String, Expr)> {
        let mut out: Vec<(String, Expr)> = Vec::new();
        for decorator in decorators {
            for argument in decorator.arguments() {
                let (start, end) = argument.span();
                if let Some(text) = source.get(start..end) {
                    out.push((text.to_string(), argument));
                }
            }
        }
        out
    }

    fn entry_decorator_candidates(
        source: &str,
        tree: &SyntaxTree,
        component: &ComponentInfo,
    ) -> Vec<(String, Expr)> {
        let Some(item) = component_item(tree, component) else {
            return Vec::new();
        };
        let decorators: Vec<crate::syntax::ast::Decorator> = item.decorators().collect();
        declaration_expression_candidates(&decorators, source)
    }

    /// The typed item of one component, by the declaration offset the reader reports.
    fn component_item(tree: &SyntaxTree, component: &ComponentInfo) -> Option<Item> {
        for item in tree.body() {
            let inner = item.declaration().unwrap_or_else(|| item.clone());
            if !matches!(
                inner.kind(),
                ItemKind::Component | ItemKind::Struct | ItemKind::Class
            ) {
                continue;
            }
            let first = item
                .decorators()
                .next()
                .map_or_else(|| item.start(), |decorator| decorator.start());
            if first == component.declaration_offset {
                return Some(inner);
            }
        }
        None
    }

    /// One component's class, as the statements the writer takes.
    #[allow(clippy::too_many_arguments)] // the tables a class is built from, all distinct
    fn class_of(
        component: &ComponentInfo,
        protocol: Protocol,
        local: &FileFacts,
        source: &str,
        input: &TypedInput<'_>,
        tree: &SyntaxTree,
        views: &UiViews,
        declarations: &[payload::DeclarativeDeclaration],
        item: &Item,
        decorators: &[crate::syntax::ast::Decorator],
    ) -> Result<aim::Statement, String> {
        let class = if protocol.v2 {
            v2_class_of(
                component,
                local,
                source,
                input,
                tree,
                views,
                declarations,
                item,
                decorators,
            )?
        } else {
            v1_class_of(
                component,
                local,
                source,
                input,
                tree,
                views,
                declarations,
                item,
                decorators,
            )?
        };
        Ok(if component.is_exported {
            aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(
                aim::ExportNamedDeclaration {
                    declaration: Some(Box::new(aim::Declaration::Class(class))),
                    specifiers: Vec::new(),
                    source: None,
                    type_only: false,
                    span: crate::build::lower::ets2aim::span::synthetic_span(),
                },
            ))
        } else {
            aim::Statement::Declaration(aim::Declaration::Class(class))
        })
    }

    /// The V1 class: `emit_v1_class`'s member order, every member from this file's
    /// constructions.
    #[allow(clippy::too_many_arguments)] // the tables a class is built from, all distinct
    fn v1_class_of(
        component: &ComponentInfo,
        local: &FileFacts,
        source: &str,
        input: &TypedInput<'_>,
        tree: &SyntaxTree,
        views: &UiViews,
        declarations: &[payload::DeclarativeDeclaration],
        item: &Item,
        decorators: &[crate::syntax::ast::Decorator],
    ) -> Result<aim::ClassDeclaration, String> {
        // A child's constructor arguments read this struct's backstores, so the names are
        // published before any call site inside `build()` is built.
        let backstores: Vec<String> = component
            .fields
            .iter()
            .filter(|field| field.decorator().is_some())
            .map(|field| field.name.clone())
            .collect();
        crate::build::ets_compile::set_v1_fields(&backstores);
        crate::build::ets_compile::set_reusable_component(component.is_reusable);
        let combined = combined_expression_candidates(item, decorators, source);
        let lookup = expression_lookup(input, source, combined);
        let expressions = |text: &str| lookup(text);
        let lowered = lowered_class(source, item, tree, component)?;
        let mut members: Vec<aim::ClassElement> = Vec::new();
        members.push(aim::ClassElement::Method(class::constructor_aim(
            component,
            local,
            &expressions,
        )));
        members.push(aim::ClassElement::Method(class::initial_params_aim(
            component,
            &expressions,
        )));
        members.push(aim::ClassElement::Method(class::update_state_vars_aim(
            component,
        )));
        members.push(aim::ClassElement::Method(class::purge_aim(component)));
        members.push(aim::ClassElement::Method(class::about_to_be_deleted_aim(
            component,
        )));
        if let Some(method) = class::update_recycle_elmt_id_aim(component) {
            members.push(aim::ClassElement::Method(method));
        }
        // The member slots, in the order the struct wrote them.
        for slot in class::member_slots(component) {
            let (offset, key) = slot;
            match key {
                "method" => {
                    let Some(element) = lowered_member(&lowered, offset) else {
                        return Err(format!(
                            "{}: no lowered member at offset {offset}",
                            component.name
                        ));
                    };
                    // A V1 struct's `get`/`set` accessors do not reach the class.
                    if let aim::ClassElement::Method(method) = &element {
                        if matches!(method.kind, aim::MethodKind::Get | aim::MethodKind::Set) {
                            continue;
                        }
                    }
                    members.push(element);
                }
                "builder" => {
                    members.push(struct_builder_method_aim(
                        component,
                        local,
                        source,
                        input,
                        tree,
                        views,
                        declarations,
                        item,
                        &lowered,
                        offset,
                    )?);
                }
                "field" => {
                    let field = component
                        .fields
                        .iter()
                        .find(|field| field.offset == offset)
                        .ok_or_else(|| format!("{}: no field at {offset}", component.name))?;
                    members.extend(field_members_aim(field, local, source, input, item)?);
                    if let Some(setter) =
                        crate::build::stage::process_component_member::controller_set_aim(
                            component, field,
                        )
                    {
                        members.push(aim::ClassElement::Method(setter));
                    }
                }
                "render" => {
                    // The span order is the scoping order: the method and its body block are
                    // allocated before the body's own nodes (see `render_method`).
                    let method_span = crate::build::lower::ets2aim::span::synthetic_span();
                    let block_span = crate::build::lower::ets2aim::span::synthetic_span();
                    let statements =
                        crate::build::stage::process_component_build::initial_render_body(
                            component, local, source,
                        )?;
                    members.push(aim::ClassElement::Method(render_method(
                        statements,
                        method_span,
                        block_span,
                    )));
                }
                other => return Err(format!("{}: unknown member slot {other}", component.name)),
            }
        }
        members.push(aim::ClassElement::Method(class::rerender_aim(local)));
        if crate::build::ets::api_available::uses_recycle_render_stack() {
            members.push(aim::ClassElement::Method(class::reset_state_vars_aim(
                component,
                &expressions,
            )));
        }
        if let Some(method) = class::entry_name_aim(component) {
            members.push(aim::ClassElement::Method(method));
        }
        Ok(aim::ClassDeclaration {
            name: component.name.clone(),
            extends: Some(class::aim_ident("ViewPU")),
            type_facts: aim::TypeFacts::none(),
            members,
            decorators: Vec::new(),
            is_abstract: false,
            is_declare: false,
            directives: aim::DirectiveFlags::default(),
            span: crate::build::lower::ets2aim::span::synthetic_span(),
        })
    }

    /// The V2 class: `emit_v2_class`'s member order.
    #[allow(clippy::too_many_arguments)] // the tables a class is built from, all distinct
    fn v2_class_of(
        component: &ComponentInfo,
        local: &FileFacts,
        source: &str,
        input: &TypedInput<'_>,
        tree: &SyntaxTree,
        views: &UiViews,
        declarations: &[payload::DeclarativeDeclaration],
        item: &Item,
        decorators: &[crate::syntax::ast::Decorator],
    ) -> Result<aim::ClassDeclaration, String> {
        crate::build::ets_compile::set_reusable_component(component.is_reusable);
        let combined = combined_expression_candidates(item, decorators, source);
        let lookup = expression_lookup(input, source, combined);
        let expressions = |text: &str| lookup(text);
        let lowered = lowered_class(source, item, tree, component)?;
        let mut class = v2::v2_class_aim(component);
        let mut members: Vec<aim::ClassElement> = Vec::new();
        members.push(aim::ClassElement::Method(v2::v2_constructor_aim(
            component,
            &expressions,
        )));
        members.push(aim::ClassElement::Method(v2::v2_reset_state_vars_aim(
            component,
            &expressions,
        )));
        for slot in class::member_slots(component) {
            let (offset, key) = slot;
            match key {
                "method" => {
                    let Some(element) = lowered_member(&lowered, offset) else {
                        return Err(format!(
                            "{}: no lowered member at offset {offset}",
                            component.name
                        ));
                    };
                    members.push(element);
                }
                "builder" => {
                    members.push(struct_builder_method_aim(
                        component,
                        local,
                        source,
                        input,
                        tree,
                        views,
                        declarations,
                        item,
                        &lowered,
                        offset,
                    )?);
                }
                "field" => {
                    let field = component
                        .fields
                        .iter()
                        .find(|field| field.offset == offset)
                        .ok_or_else(|| format!("{}: no field at {offset}", component.name))?;
                    let candidates = field_expression_candidates(source, item, field);
                    let field_lookup = expression_lookup(input, source, candidates);
                    let field_expressions = |text: &str| field_lookup(text);
                    members.push(v2::v2_field_declaration_aim(field, &field_expressions));
                }
                "render" => {
                    // The span order is the scoping order: the method and its body block are
                    // allocated before the body's own nodes (see `render_method`).
                    let method_span = crate::build::lower::ets2aim::span::synthetic_span();
                    let block_span = crate::build::lower::ets2aim::span::synthetic_span();
                    let statements =
                        crate::build::stage::process_component_build::initial_render_body(
                            component, local, source,
                        )?;
                    members.push(aim::ClassElement::Method(render_method(
                        statements,
                        method_span,
                        block_span,
                    )));
                }
                other => return Err(format!("{}: unknown member slot {other}", component.name)),
            }
        }
        if let Some(method) = v2::v2_update_state_vars_aim(component) {
            members.push(aim::ClassElement::Method(method));
        }
        members.push(aim::ClassElement::Method(class::rerender_aim(local)));
        if let Some(method) = class::entry_name_aim(component) {
            members.push(aim::ClassElement::Method(method));
        }
        class.members = members;
        Ok(class)
    }

    /// The class members the shared lowering hands out, with the UI-DSL bodies taken out of
    /// its sight first.
    ///
    /// `build()` and the `@Builder` / `@LocalBuilder` / `@Styles` members are ArkUI, not
    /// TypeScript: their bodies are built here (from [`frames`] and the article's own message
    /// calls), never from a generic statement lowering, so the shared lowering must not be
    /// asked to read them. Emptying those bodies in a same-length copy of the source leaves
    /// every offset where the original parse put it, and the skeleton it returns is the member
    /// head — name, parameters, decorators, accessibility — this module fills the bodies of.
    fn lowered_class(
        source: &str,
        item: &Item,
        tree: &SyntaxTree,
        component: &ComponentInfo,
    ) -> Result<aim::ClassDeclaration, String> {
        let Some(sanitized) = sanitized_source(item, source) else {
            return TypedInput::new(tree)
                .component_class(source, item)
                .ok_or_else(|| format!("{}: the class members did not lower", component.name));
        };
        let sanitized_tree = syntax_tree(&sanitized)?;
        let sanitized_item = component_item(&sanitized_tree, component)
            .ok_or_else(|| format!("{}: the emptied source lost the struct", component.name))?;
        TypedInput::new(&sanitized_tree)
            .component_class(&sanitized, &sanitized_item)
            .ok_or_else(|| format!("{}: the class members did not lower", component.name))
    }

    /// `source` with the bodies of the members that write ArkUI emptied (`{}` padded with
    /// spaces): the same length, so every offset still names the same byte.
    fn sanitized_source(item: &Item, source: &str) -> Option<String> {
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        for member in item.members() {
            let decorated = member.decorators().any(|decorator| {
                matches!(
                    decorator.name().as_deref(),
                    Some("Builder" | "LocalBuilder" | "Styles")
                )
            });
            let builds = matches!(
                member.class_element_kind(),
                crate::syntax::ast::ClassElementKind::Method
            ) && member.name().as_deref() == Some("build");
            if !(decorated || builds) {
                continue;
            }
            if let Some(block) = member.block_body() {
                let (start, end) = block.span();
                if end > start + 1 {
                    ranges.push((start, end));
                }
            }
        }
        if ranges.is_empty() {
            return None;
        }
        let mut bytes = source.as_bytes().to_vec();
        for (start, end) in ranges {
            bytes[start] = b'{';
            for byte in bytes.iter_mut().take(end).skip(start + 1) {
                *byte = b' ';
            }
            bytes[end - 1] = b'}';
        }
        String::from_utf8(bytes).ok()
    }

    /// The plain class a non-component declaration becomes in the expansion.
    ///
    /// `lower_slice` applies the masking pass's whole-file decisions to this declaration's range
    /// (the `struct` -> `class` spelling and the child-block arrow); the result is ordinary
    /// TypeScript, so the typed lowering builds the class from it.
    fn plain_declaration_class(
        source: &str,
        item: &Item,
        tree: &SyntaxTree,
    ) -> Option<aim::ClassDeclaration> {
        let start = item
            .decorators()
            .next()
            .map_or_else(|| item.start(), |decorator| decorator.start());
        let (_, end) = item.span();
        if end <= start {
            return None;
        }
        let text = typed_file::declaration_text(source, tree, start, end)?;
        let probe = std::env::var("PROBE_PLAIN").is_ok();
        if probe {
            eprintln!("PLAIN slice: {text:?}");
        }
        let tree = match SyntaxTree::parse(&text) {
            Ok(tree) => tree,
            Err(error) => {
                if probe {
                    eprintln!("PLAIN parse error: {error:?}");
                }
                return None;
            }
        };
        if !tree.errors().is_empty() {
            if probe {
                eprintln!("PLAIN tree errors: {:?}", tree.errors());
            }
            return None;
        }
        let parsed = tree.body().next()?;
        let inner = parsed.declaration().unwrap_or_else(|| parsed.clone());
        if !matches!(inner.kind(), ItemKind::Struct | ItemKind::Class) {
            if probe {
                eprintln!("PLAIN kind = {:?}", inner.kind());
            }
            return None;
        }
        let class = TypedInput::new(&tree).component_class(&text, &inner);
        if probe {
            eprintln!("PLAIN class: {}", class.is_some());
        }
        class
    }

    /// `initialRender`, with the body's block carrying a synthetic span: the writer keys a
    /// function's lexical environment on the block site, and `class::aim_method` writes `(0,0)`
    /// there (it is the text arm's shared helper as well).
    fn render_method(
        statements: Vec<aim::Statement>,
        method_span: aim::AimSpan,
        block_span: aim::AimSpan,
    ) -> aim::MethodDefinition {
        aim::MethodDefinition {
            kind: aim::MethodKind::Method,
            key: "initialRender".to_string(),
            computed: false,
            params: Vec::new(),
            return_type_facts: aim::TypeFacts::none(),
            body: Some(aim::Block {
                directives: Vec::new(),
                statements,
                span: block_span,
            }),
            is_static: false,
            is_abstract: false,
            is_async: false,
            is_generator: false,
            accessibility: None,
            decorators: Vec::new(),
            span: method_span,
        }
    }

    /// `initialRender`'s member slot
    /// The lowered class member at one source offset: `comp.method_offsets` and
    /// `comp.struct_builder_methods` carry `span_with_decorators().0`.
    fn lowered_member(lowered: &aim::ClassDeclaration, offset: usize) -> Option<aim::ClassElement> {
        lowered
            .members
            .iter()
            .find(|member| match member {
                aim::ClassElement::Method(method) => method.span.start as usize == offset,
                aim::ClassElement::Property(property) => property.span.start as usize == offset,
                _ => false,
            })
            .cloned()
    }

    /// One field's class members (`emit_v1_field_declaration`'s answer): the property run and
    /// its get/set accessors, with this field's own expressions.
    fn field_members_aim(
        field: &FieldInfo,
        local: &FileFacts,
        source: &str,
        input: &TypedInput<'_>,
        item: &Item,
    ) -> Result<Vec<aim::ClassElement>, String> {
        let candidates = field_expression_candidates(source, item, field);
        let lookup = expression_lookup(input, source, candidates);
        let expressions = |text: &str| lookup(text);
        crate::build::stage::process_component_member::field_elements_aim(
            field,
            local,
            &expressions,
        )
        .ok_or_else(|| {
            format!(
                "{}: the field did not construct (initial={:?} type={:?} decorators={:?})",
                field.name,
                field.initial,
                field.type_text,
                field.decorator().map(str::to_string)
            )
        })
    }

    /// The typed member of one field: [`FieldInfo::offset`] is the **name**'s offset
    /// (`field_of`: `offset: name_start`), not the member's first byte.
    fn field_member(item: &Item, field: &FieldInfo) -> Option<Member> {
        item.members()
            .find(|member| member.name_span().map(|span| span.0) == Some(field.offset))
    }

    fn field_expression_candidates(
        source: &str,
        item: &Item,
        field: &FieldInfo,
    ) -> Vec<(String, Expr)> {
        field_member(item, field)
            .map(|member| member_expression_candidates(&member, source))
            .unwrap_or_default()
    }

    fn combined_expression_candidates(
        item: &Item,
        decorators: &[crate::syntax::ast::Decorator],
        source: &str,
    ) -> Vec<(String, Expr)> {
        let mut candidates = declaration_expression_candidates(decorators, source);
        for member in item.members() {
            candidates.extend(member_expression_candidates(&member, source));
        }
        candidates
    }

    /// One struct-level `@Builder` / `@LocalBuilder` method as the member `emit_struct_builder_method`
    /// writes: a method with the trailing `parent = null` parameter, or — for a `@LocalBuilder`
    /// — a property whose arrow reads the parent from the context stack.
    #[allow(clippy::too_many_arguments)] // the tables a member is built from, all distinct
    fn struct_builder_method_aim(
        component: &ComponentInfo,
        local: &FileFacts,
        source: &str,
        input: &TypedInput<'_>,
        _tree: &SyntaxTree,
        _views: &UiViews,
        _declarations: &[payload::DeclarativeDeclaration],
        item: &Item,
        lowered: &aim::ClassDeclaration,
        offset: usize,
    ) -> Result<aim::ClassElement, String> {
        let method = component
            .struct_builder_methods
            .iter()
            .find(|method| method.offset == offset)
            .ok_or_else(|| format!("{}: no struct builder at {offset}", component.name))?;
        let member = item
            .members()
            .find(|member| member.span_with_decorators().0 == method.offset)
            .ok_or_else(|| format!("{}: no typed member for a builder", component.name))?;
        let block = member
            .block_body()
            .ok_or_else(|| format!("{}: the builder wrote no block", component.name))?;
        // The body is the component route's own construction (`aim_build::builder_method_body`):
        // the same payload walk as `build()`, so every attribute write carries
        // `rewrite_attribute_values` (`$$` / `!!` / `{builder:…}` / object properties), the
        // `@Extend` / `@AnimatableExtend` calls, the `.animation` context and the statement-level
        // `this.X(…)` → `this.X.bind(this)(…)` binding. The generic frame walker
        // (`ets2aim::frames::body`) answered the head of this shape but not those rewrites.
        let builder_name = struct_builder_name(&method.signature);
        let body = crate::build::stage::process_component_build::builder_method_body(
            component,
            local,
            source,
            input,
            &block,
            &builder_name,
        )?;
        let Some(aim::ClassElement::Method(skeleton)) = lowered_member(lowered, offset) else {
            return Err(format!(
                "{}: the builder has no lowered skeleton",
                component.name
            ));
        };
        let is_local = local.names.contains(&builder_name);
        if is_local {
            let arrow = aim::Expression::Arrow(aim::ArrowFunctionExpression {
                params: skeleton.params,
                return_type_facts: aim::TypeFacts::none(),
                body: aim::ArrowBody::Block(aim::Block {
                    directives: Vec::new(),
                    statements: std::iter::once(builder_parent_statement())
                        .chain(body)
                        .collect(),
                    span: crate::build::lower::ets2aim::span::synthetic_span(),
                }),
                is_async: false,
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            });
            return Ok(aim::ClassElement::Property(aim::PropertyDefinition {
                key: skeleton.key,
                computed: false,
                type_facts: aim::TypeFacts::none(),
                field_type: aim::FieldType::none(),
                field_type_members: Vec::new(),
                init: Some(arrow),
                is_static: false,
                readonly: false,
                accessibility: None,
                optional: false,
                definite: false,
                is_abstract: false,
                decorators: Vec::new(),
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            }));
        }
        let mut params = skeleton.params;
        params.push(parent_parameter());
        Ok(aim::ClassElement::Method(aim::MethodDefinition {
            kind: aim::MethodKind::Method,
            key: skeleton.key,
            computed: false,
            params,
            return_type_facts: skeleton.return_type_facts,
            body: Some(aim::Block {
                directives: Vec::new(),
                statements: body,
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            }),
            is_static: skeleton.is_static,
            is_abstract: false,
            is_async: skeleton.is_async,
            is_generator: false,
            accessibility: skeleton.accessibility,
            decorators: Vec::new(),
            span: crate::build::lower::ets2aim::span::synthetic_span(),
        }))
    }

    /// The declared name of a struct builder method (`private badge(text)` → `badge`).
    fn struct_builder_name(signature: &str) -> String {
        signature
            .split('(')
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .last()
            .unwrap_or_default()
            .to_string()
    }

    /// The trailing `parent = null` parameter a struct `@Builder` method takes
    /// (`with_parent_param`).
    fn parent_parameter() -> aim::Parameter {
        aim::Parameter {
            binding: aim::BindingPattern::Identifier(
                crate::build::stage::pre_define::COMPONENT_CONSTRUCTOR_PARENT.to_string(),
            ),
            type_facts: aim::TypeFacts::none(),
            default: Some(aim::Expression::Null(aim::NullLiteral {
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            })),
            rest: false,
            optional: false,
            accessibility: None,
            readonly: false,
            is_override: false,
            span: crate::build::lower::ets2aim::span::synthetic_span(),
        }
    }

    /// `const parent = PUV2ViewBase.contextStack && PUV2ViewBase.contextStack.length ?
    /// PUV2ViewBase.contextStack[PUV2ViewBase.contextStack.length - 1] : null;`
    fn builder_parent_statement() -> aim::Statement {
        let stack = || class::aim_member(class::aim_ident("PUV2ViewBase"), "contextStack");
        let length = || class::aim_member(stack(), "length");
        let test = class::aim_logical(stack(), "&&", length());
        let consequent = aim::Expression::ComputedMember(aim::ComputedMemberExpression {
            object: Box::new(stack()),
            expression: Box::new(aim::Expression::Binary(aim::BinaryExpression {
                left: Box::new(length()),
                operator: "-".to_string(),
                right: Box::new(aim::Expression::Numeric(aim::NumericLiteral {
                    raw: "1".to_string(),
                    span: crate::build::lower::ets2aim::span::synthetic_span(),
                })),
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            })),
            optional: false,
            span: crate::build::lower::ets2aim::span::synthetic_span(),
        });
        let conditional = aim::Expression::Conditional(aim::ConditionalExpression {
            test: Box::new(test),
            consequent: Box::new(consequent),
            alternate: Box::new(aim::Expression::Null(aim::NullLiteral {
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            })),
            span: crate::build::lower::ets2aim::span::synthetic_span(),
        });
        aim::Statement::Declaration(aim::Declaration::Variable(aim::VariableDeclaration {
            kind: aim::VariableKind::Const,
            declarations: vec![aim::VariableDeclarator {
                binding: aim::BindingPattern::Identifier(
                    crate::build::stage::pre_define::COMPONENT_CONSTRUCTOR_PARENT.to_string(),
                ),
                type_facts: aim::TypeFacts::none(),
                init: Some(conditional),
                definite: false,
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            }],
            is_declare: false,
            span: crate::build::lower::ets2aim::span::synthetic_span(),
        }))
    }

    /// The `registerNamedRoute` footer of one `@Entry` page, as AIM.
    #[allow(clippy::too_many_arguments)] // the footer's own facts, all distinct
    fn route_footer_aim(
        form: ModulePackageForm,
        component: &str,
        bundle: &str,
        module_name: &str,
        page_module: &str,
        page: &str,
        entry: &EntryArguments,
        lookup: &dyn Fn(&str) -> Option<aim::Expression>,
    ) -> Result<aim::Statement, String> {
        let page_full_path = format!("{page_module}/src/main/ets/{page}");
        let page_path = form.page_path(page, &page_full_path);
        let page_full_path = form.page_full_path(&page_full_path);
        let object = aim::Expression::Object(aim::ObjectExpression {
            properties: vec![
                aim_object_property("bundleName", footer_value_aim(&form.bundle(bundle))),
                aim_object_property("moduleName", footer_value_aim(&form.module(module_name))),
                aim_object_property("pagePath", class::aim_string(&page_path)),
                aim_object_property("pageFullPath", class::aim_string(&page_full_path)),
                aim_object_property("integratedHsp", class::aim_string(form.integrated_hsp())),
                aim_object_property("moduleType", class::aim_string(form.module_type())),
            ],
            span: crate::build::lower::ets2aim::span::synthetic_span(),
        });
        let storage = if let Some(storage) = &entry.storage {
            Some(lookup(storage).ok_or_else(|| {
                format!("{component}: the @Entry storage expression did not lower")
            })?)
        } else if entry.use_shared_storage {
            Some(aim::Expression::Conditional(aim::ConditionalExpression {
                test: Box::new(aim::Expression::Boolean(aim::BooleanLiteral {
                    value: true,
                    span: crate::build::lower::ets2aim::span::synthetic_span(),
                })),
                consequent: Box::new(class::aim_call(
                    class::aim_member(class::aim_ident("LocalStorage"), "getShared"),
                    Vec::new(),
                )),
                alternate: Box::new(class::aim_undefined()),
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            }))
        } else {
            None
        };
        let construct = |route: aim::Expression| -> aim::Expression {
            let mut arguments: Vec<aim::Expression> = vec![
                class::aim_undefined(),
                aim::Expression::Object(aim::ObjectExpression {
                    properties: Vec::new(),
                    span: crate::build::lower::ets2aim::span::synthetic_span(),
                }),
            ];
            if let Some(storage) = &storage {
                arguments.push(storage.clone());
            }
            let call = class::aim_call(
                class::aim_ident("registerNamedRoute"),
                vec![
                    aim::Expression::Arrow(aim::ArrowFunctionExpression {
                        params: Vec::new(),
                        return_type_facts: aim::TypeFacts::none(),
                        body: aim::ArrowBody::Expression(Box::new(aim::Expression::New(
                            aim::NewExpression {
                                callee: Box::new(class::aim_ident(component)),
                                arguments,
                                span: crate::build::lower::ets2aim::span::synthetic_span(),
                            },
                        ))),
                        is_async: false,
                        span: crate::build::lower::ets2aim::span::synthetic_span(),
                    }),
                    route,
                    object.clone(),
                ],
            );
            call
        };
        let empty = || class::aim_string("");
        if !entry.object {
            return Ok(class::aim_expr(construct(empty())));
        }
        let Some(route_name) = &entry.route_name else {
            return Ok(aim::Statement::Block(aim::Block {
                directives: Vec::new(),
                statements: vec![class::aim_expr(construct(empty()))],
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            }));
        };
        let route_name = lookup(route_name)
            .ok_or_else(|| format!("{component}: the @Entry route name did not lower"))?;
        let named = class::aim_expr(construct(class::aim_ident("routeNameNode")));
        let mut statements = vec![let_route_name(route_name)];
        if entry.storage.is_none() && !entry.use_shared_storage {
            statements.push(named);
        } else {
            statements.push(aim::Statement::If(aim::IfStatement {
                test: aim::Expression::Binary(aim::BinaryExpression {
                    left: Box::new(class::aim_ident("routeNameNode")),
                    operator: "!=".to_string(),
                    right: Box::new(class::aim_undefined()),
                    span: crate::build::lower::ets2aim::span::synthetic_span(),
                }),
                consequent: Box::new(aim::Statement::Block(aim::Block {
                    directives: Vec::new(),
                    statements: vec![named],
                    span: crate::build::lower::ets2aim::span::synthetic_span(),
                })),
                alternate: Some(Box::new(aim::Statement::Block(aim::Block {
                    directives: Vec::new(),
                    statements: vec![class::aim_expr(construct(empty()))],
                    span: crate::build::lower::ets2aim::span::synthetic_span(),
                }))),
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            }));
        }
        Ok(aim::Statement::Block(aim::Block {
            directives: Vec::new(),
            statements,
            span: crate::build::lower::ets2aim::span::synthetic_span(),
        }))
    }

    /// `let routeNameNode = <expression>;`
    fn let_route_name(expression: aim::Expression) -> aim::Statement {
        aim::Statement::Declaration(aim::Declaration::Variable(aim::VariableDeclaration {
            kind: aim::VariableKind::Let,
            declarations: vec![aim::VariableDeclarator {
                binding: aim::BindingPattern::Identifier("routeNameNode".to_string()),
                type_facts: aim::TypeFacts::none(),
                init: Some(expression),
                definite: false,
                span: crate::build::lower::ets2aim::span::synthetic_span(),
            }],
            is_declare: false,
            span: crate::build::lower::ets2aim::span::synthetic_span(),
        }))
    }

    fn aim_object_property(key: &str, value: aim::Expression) -> aim::ObjectProperty {
        aim::ObjectProperty {
            kind: aim::PropertyKind::Init,
            key: Some(key.to_string()),
            computed: false,
            value: Some(value),
            method: false,
            shorthand: false,
            span: crate::build::lower::ets2aim::span::synthetic_span(),
        }
    }

    fn footer_value_aim(value: &FooterValue) -> aim::Expression {
        match value {
            FooterValue::Literal(text) => class::aim_string(text),
            FooterValue::Identifier(name) => class::aim_ident(name),
        }
    }

    /// One statement AIM has no node for, kept as its own bytes (the transitional carrier the
    /// shared lowering's refusal already falls back to).
    fn pending_statement(raw: &str, start: usize, end: usize) -> aim::Statement {
        #[expect(deprecated)]
        {
            aim::Statement::PendingDeclaration(aim::PendingDeclaration {
                raw: raw.to_string(),
                span: aim::AimSpan::new(start as u32, end as u32),
            })
        }
    }

    fn is_import_equals(line: &str) -> bool {
        let text = line.trim_start();
        let Some(rest) = text.strip_prefix("import ") else {
            return false;
        };
        rest.contains("= require(")
    }

    // ===========================================================================
    // R7C in-situ gate: the direct expansion vs the expanded text, through the writer
    // ===========================================================================

    #[cfg(test)]
    mod aim_expand_gate {
        use super::*;
        use crate::aim::backend::abc::lower::ProgramLowering;
        use crate::aim::backend::abc::writer::write_program;

        const RECORD: &str = "entry/src/main/ets/pages/Index";

        fn abc(file: &aim::AimFile) -> Vec<u8> {
            let mut lowering = ProgramLowering::new();
            lowering.push(file, RECORD).expect("the AIM must lower");
            write_program(&lowering.finish().program).expect("the program must write")
        }

        /// This fixture's component table, dropped before the next fixture installs its own.
        fn install_fixture_index(directory: &std::path::Path, source: &str) {
            const FIXTURE_SOURCE: &str = "input";
            crate::build::compile::component_index::clear_gate_index();
            crate::build::compile::component_index::restore_source(None);
            let owner = directory
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("fixture")
                .to_string();
            let declarations = crate::build::compile::component_index::scan_declarations(
                &owner,
                FIXTURE_SOURCE,
                source,
            );
            if declarations.is_empty() {
                return;
            }
            let mut table = Default::default();
            crate::build::compile::component_index::record(
                &mut table,
                &owner,
                FIXTURE_SOURCE,
                declarations,
            );
            crate::build::compile::component_index::set_gate_index(table);
            crate::build::compile::component_index::set_current_source(&owner, FIXTURE_SOURCE);
        }

        #[test]
        #[ignore]
        fn probe_change_events() {
            let name = std::env::var("PROBE_CLASS_FIXTURE").expect("PROBE_CLASS_FIXTURE");
            let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures")
                .join(&name);
            let source = std::fs::read_to_string(fixture.join("input.ets")).expect("input");
            let rewritten = crate::build::ets_compile::rewrite_api_available(&source);
            let animated = crate::build::stage::process_ui_syntax::rewrite_animate_to(&rewritten);
            let (masked, _, _) = crate::build::ets_compile::mask_sendable(&animated);
            let (source, _) = crate::build::ets_compile::mask_concurrent(&masked);
            let opts = TranspileOptions {
                kit_config_dirs: &[],
                project_builders: &[],
                route: None,
            };
            install_fixture_index(&fixture, &source);
            let protocol = match crate::build::lower::ui_syntax::route::detect(&source) {
                crate::build::lower::ui_syntax::route::Route::V2 => V2_PROTOCOL,
                _ => V1_PROTOCOL,
            };
            let text = super::expand_component_file_with(&source, &opts, protocol).expect("text");
            let text_aim = crate::build::lower::staged_text::lower(&text).expect("text aim");
            let direct = super::aim_expand::expand_component_file_aim(&source, &opts, protocol)
                .expect("direct");
            for (label, file) in [("text", &text_aim), ("direct", &direct)] {
                // The whole file first: a `create` argument or a top-level statement can carry the
                // binding too, and the class-method walk below would miss those.
                let mut file_total = 0usize;
                let mut file_sites: Vec<String> = Vec::new();
                for statement in &file.statements {
                    file_total += count_change_event_sites(statement, "", &mut file_sites);
                }
                println!("{label} file changeEvent total={file_total} {file_sites:?}");
                let mut total = 0usize;
                let mut per_member: Vec<String> = Vec::new();
                for statement in &file.statements {
                    let class = match statement {
                        aim::Statement::Declaration(aim::Declaration::Class(class)) => Some(class),
                        aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(
                            export,
                        )) => match export.declaration.as_deref() {
                            Some(aim::Declaration::Class(class)) => Some(class),
                            _ => None,
                        },
                        _ => None,
                    };
                    let Some(class) = class else { continue };
                    for member in &class.members {
                        let (key, statements) = match member {
                            aim::ClassElement::Method(method) => {
                                let body = method
                                    .body
                                    .as_ref()
                                    .map(|body| body.statements.as_slice())
                                    .unwrap_or(&[]);
                                (method.key.clone(), body)
                            }
                            aim::ClassElement::Property(property) => {
                                let mut count = 0usize;
                                let mut sites: Vec<String> = Vec::new();
                                if let Some(init) = property.init.as_ref() {
                                    count +=
                                        count_change_event_sites_expression(init, "", &mut sites);
                                }
                                if count > 0 {
                                    per_member.push(format!(
                                        "{}.{}(field)={count} {sites:?}",
                                        class.name, property.key
                                    ));
                                }
                                total += count;
                                continue;
                            }
                            aim::ClassElement::StaticBlock(block) => {
                                let mut count = 0usize;
                                let mut sites: Vec<String> = Vec::new();
                                for inner in &block.body {
                                    count += count_change_event_sites(inner, "", &mut sites);
                                }
                                if count > 0 {
                                    per_member
                                        .push(format!("{}.<static>={count} {sites:?}", class.name));
                                }
                                total += count;
                                continue;
                            }
                            _ => continue,
                        };
                        let mut count = 0usize;
                        let mut sites: Vec<String> = Vec::new();
                        for inner in statements {
                            count += count_change_event_sites(inner, "", &mut sites);
                        }
                        if count > 0 {
                            per_member.push(format!("{}.{}={count} {:?}", class.name, key, sites));
                        }
                        total += count;
                    }
                }
                println!("{label} changeEvent total={total} {:?}", per_member);
            }
        }

        /// Objects with a `changeEvent` member, with the nearest call callee as context.
        fn count_change_event_sites(
            statement: &aim::Statement,
            context: &str,
            out: &mut Vec<String>,
        ) -> usize {
            match statement {
                aim::Statement::Expression(expression) => {
                    count_change_event_sites_expression(&expression.expression, context, out)
                }
                aim::Statement::Block(block) => block
                    .statements
                    .iter()
                    .map(|inner| count_change_event_sites(inner, context, out))
                    .sum(),
                aim::Statement::If(node) => {
                    count_change_event_sites(&node.consequent, context, out)
                        + node
                            .alternate
                            .as_ref()
                            .map(|alternate| count_change_event_sites(alternate, context, out))
                            .unwrap_or(0)
                }
                aim::Statement::Return(node) => node
                    .argument
                    .as_ref()
                    .map(|argument| count_change_event_sites_expression(argument, context, out))
                    .unwrap_or(0),
                aim::Statement::Declaration(aim::Declaration::Variable(variable)) => variable
                    .declarations
                    .iter()
                    .filter_map(|declarator| declarator.init.as_ref())
                    .map(|init| count_change_event_sites_expression(init, context, out))
                    .sum(),
                aim::Statement::For(node) => {
                    count_change_event_sites(&node.body, context, out)
                        + node
                            .update
                            .as_ref()
                            .map(|update| count_change_event_sites_expression(update, context, out))
                            .unwrap_or(0)
                }
                aim::Statement::ForOf(node) => count_change_event_sites(&node.body, context, out),
                aim::Statement::While(node) => {
                    count_change_event_sites(&node.body, context, out)
                        + count_change_event_sites_expression(&node.test, context, out)
                }
                aim::Statement::DoWhile(node) => {
                    count_change_event_sites(&node.body, context, out)
                        + count_change_event_sites_expression(&node.test, context, out)
                }
                aim::Statement::Switch(node) => {
                    let mut sum =
                        count_change_event_sites_expression(&node.discriminant, context, out);
                    for case in &node.cases {
                        if let Some(test) = &case.test {
                            sum += count_change_event_sites_expression(test, context, out);
                        }
                        for inner in &case.statements {
                            sum += count_change_event_sites(inner, context, out);
                        }
                    }
                    sum
                }
                aim::Statement::Try(node) => {
                    let mut sum = count_change_event_sites(
                        &aim::Statement::Block(node.block.clone()),
                        context,
                        out,
                    );
                    if let Some(handler) = &node.handler {
                        sum += count_change_event_sites(
                            &aim::Statement::Block(handler.body.clone()),
                            context,
                            out,
                        );
                    }
                    if let Some(finalizer) = &node.finalizer {
                        sum += count_change_event_sites(
                            &aim::Statement::Block(finalizer.clone()),
                            context,
                            out,
                        );
                    }
                    sum
                }
                aim::Statement::Labeled(node) => count_change_event_sites(&node.body, context, out),
                _ => 0,
            }
        }

        fn count_change_event_sites_expression(
            expression: &aim::Expression,
            context: &str,
            out: &mut Vec<String>,
        ) -> usize {
            use aim::Expression as E;
            match expression {
                E::Object(object) => {
                    let own = if object
                        .properties
                        .iter()
                        .any(|property| property.key.as_deref() == Some("changeEvent"))
                    {
                        out.push(format!("[{context}]"));
                        1
                    } else {
                        0
                    };
                    own + object
                        .properties
                        .iter()
                        .filter_map(|property| property.value.as_ref())
                        .map(|value| count_change_event_sites_expression(value, context, out))
                        .sum::<usize>()
                }
                E::Call(call) => {
                    let callee = match call.callee.as_ref() {
                        E::StaticMember(member) => {
                            format!("{}.{}", expression_detail(&member.object), member.property)
                        }
                        E::Identifier(identifier) => identifier.name.clone(),
                        _ => String::new(),
                    };
                    let context = if callee.is_empty() {
                        context.to_string()
                    } else {
                        callee
                    };
                    count_change_event_sites_expression(&call.callee, context.as_str(), out)
                        + call
                            .arguments
                            .iter()
                            .map(|argument| match argument {
                                aim::Argument::Expression(expression) => {
                                    count_change_event_sites_expression(
                                        expression,
                                        context.as_str(),
                                        out,
                                    )
                                }
                                aim::Argument::Spread(spread) => {
                                    count_change_event_sites_expression(
                                        &spread.argument,
                                        context.as_str(),
                                        out,
                                    )
                                }
                            })
                            .sum::<usize>()
                }
                E::Arrow(arrow) => match &arrow.body {
                    aim::ArrowBody::Block(block) => block
                        .statements
                        .iter()
                        .map(|inner| count_change_event_sites(inner, context, out))
                        .sum(),
                    aim::ArrowBody::Expression(expression) => {
                        count_change_event_sites_expression(expression, context, out)
                    }
                },
                E::Parenthesized(paren) => {
                    count_change_event_sites_expression(&paren.expression, context, out)
                }
                E::StaticMember(member) => {
                    count_change_event_sites_expression(&member.object, context, out)
                }
                E::ComputedMember(member) => {
                    count_change_event_sites_expression(&member.object, context, out)
                        + count_change_event_sites_expression(&member.expression, context, out)
                }
                E::Conditional(conditional) => {
                    count_change_event_sites_expression(&conditional.test, context, out)
                        + count_change_event_sites_expression(&conditional.consequent, context, out)
                        + count_change_event_sites_expression(&conditional.alternate, context, out)
                }
                E::Assignment(assignment) => {
                    count_change_event_sites_expression(&assignment.right, context, out)
                }
                E::Binary(binary) => {
                    count_change_event_sites_expression(&binary.left, context, out)
                        + count_change_event_sites_expression(&binary.right, context, out)
                }
                E::Array(array) => array
                    .elements
                    .iter()
                    .map(|element| match element {
                        aim::ArrayElement::Expression(expression) => {
                            count_change_event_sites_expression(expression, context, out)
                        }
                        _ => 0,
                    })
                    .sum(),
                _ => 0,
            }
        }

        /// Objects with a `changeEvent` member, counted recursively.
        fn count_change_event_statement(statement: &aim::Statement) -> usize {
            match statement {
                aim::Statement::Expression(expression) => {
                    count_change_event_expression(&expression.expression)
                }
                aim::Statement::Block(block) => block
                    .statements
                    .iter()
                    .map(count_change_event_statement)
                    .sum(),
                aim::Statement::If(node) => {
                    count_change_event_statement(&node.consequent)
                        + node
                            .alternate
                            .as_ref()
                            .map(|alternate| count_change_event_statement(alternate))
                            .unwrap_or(0)
                }
                aim::Statement::Return(node) => node
                    .argument
                    .as_ref()
                    .map(count_change_event_expression)
                    .unwrap_or(0),
                aim::Statement::Declaration(aim::Declaration::Variable(variable)) => variable
                    .declarations
                    .iter()
                    .filter_map(|declarator| declarator.init.as_ref())
                    .map(count_change_event_expression)
                    .sum(),
                _ => 0,
            }
        }

        fn count_change_event_expression(expression: &aim::Expression) -> usize {
            use aim::Expression as E;
            match expression {
                E::Object(object) => {
                    let own = usize::from(
                        object
                            .properties
                            .iter()
                            .any(|property| property.key.as_deref() == Some("changeEvent")),
                    );
                    own + object
                        .properties
                        .iter()
                        .filter_map(|property| property.value.as_ref())
                        .map(count_change_event_expression)
                        .sum::<usize>()
                }
                E::Call(call) => {
                    count_change_event_expression(&call.callee)
                        + call
                            .arguments
                            .iter()
                            .map(|argument| match argument {
                                aim::Argument::Expression(expression) => {
                                    count_change_event_expression(expression)
                                }
                                aim::Argument::Spread(spread) => {
                                    count_change_event_expression(&spread.argument)
                                }
                            })
                            .sum::<usize>()
                }
                E::Arrow(arrow) => match &arrow.body {
                    aim::ArrowBody::Block(block) => block
                        .statements
                        .iter()
                        .map(count_change_event_statement)
                        .sum(),
                    aim::ArrowBody::Expression(expression) => {
                        count_change_event_expression(expression)
                    }
                },
                E::Parenthesized(paren) => count_change_event_expression(&paren.expression),
                E::StaticMember(member) => count_change_event_expression(&member.object),
                E::ComputedMember(member) => {
                    count_change_event_expression(&member.object)
                        + count_change_event_expression(&member.expression)
                }
                E::Conditional(conditional) => {
                    count_change_event_expression(&conditional.test)
                        + count_change_event_expression(&conditional.consequent)
                        + count_change_event_expression(&conditional.alternate)
                }
                E::Assignment(assignment) => count_change_event_expression(&assignment.right),
                E::Binary(binary) => {
                    count_change_event_expression(&binary.left)
                        + count_change_event_expression(&binary.right)
                }
                E::Array(array) => array
                    .elements
                    .iter()
                    .map(|element| match element {
                        aim::ArrayElement::Expression(expression) => {
                            count_change_event_expression(expression)
                        }
                        _ => 0,
                    })
                    .sum(),
                _ => 0,
            }
        }

        #[test]
        #[ignore]
        fn probe_class_members() {
            let name = std::env::var("PROBE_CLASS_FIXTURE").expect("PROBE_CLASS_FIXTURE");
            let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures")
                .join(&name);
            let source = std::fs::read_to_string(fixture.join("input.ets")).expect("input");
            let rewritten = crate::build::ets_compile::rewrite_api_available(&source);
            let animated = crate::build::stage::process_ui_syntax::rewrite_animate_to(&rewritten);
            let (masked, _, _) = crate::build::ets_compile::mask_sendable(&animated);
            let (source, _) = crate::build::ets_compile::mask_concurrent(&masked);
            let opts = TranspileOptions {
                kit_config_dirs: &[],
                project_builders: &[],
                route: None,
            };
            install_fixture_index(&fixture, &source);
            let protocol = match crate::build::lower::ui_syntax::route::detect(&source) {
                crate::build::lower::ui_syntax::route::Route::V2 => V2_PROTOCOL,
                _ => V1_PROTOCOL,
            };
            eprintln!(
                "PROBE_FLAG pre-text={}",
                crate::build::ets::api_available::uses_recycle_render_stack()
            );
            let text = super::expand_component_file_with(&source, &opts, protocol).expect("text");
            eprintln!(
                "PROBE_FLAG post-text={}",
                crate::build::ets::api_available::uses_recycle_render_stack()
            );
            let text_aim = crate::build::lower::staged_text::lower(&text).expect("text aim");
            let direct = super::aim_expand::expand_component_file_aim(&source, &opts, protocol)
                .expect("direct");
            for (label, file) in [("text", &text_aim), ("direct", &direct)] {
                for (index, statement) in file.statements.iter().enumerate() {
                    println!("{label} top[{index}] {}", top_kind(statement));
                    let class = match statement {
                        aim::Statement::Declaration(aim::Declaration::Class(class)) => Some(class),
                        aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(
                            export,
                        )) => match export.declaration.as_deref() {
                            Some(aim::Declaration::Class(class)) => Some(class),
                            _ => None,
                        },
                        _ => None,
                    };
                    let Some(class) = class else { continue };
                    println!(
                        "{label} class {} decorators={:?}",
                        class.name,
                        class
                            .decorators
                            .iter()
                            .map(|decorator| decorator.name.clone())
                            .collect::<Vec<_>>()
                    );
                    for member in &class.members {
                        match member {
                            aim::ClassElement::Method(method) => {
                                let body = method
                                    .body
                                    .as_ref()
                                    .map(|body| body.statements.len())
                                    .unwrap_or(0);
                                println!(
                                    "{label}   method {} params={} stmts={body}",
                                    method.key,
                                    method.params.len()
                                );
                                if let Some(body) = &method.body {
                                    for (index, inner) in body.statements.iter().enumerate() {
                                        println!(
                                            "{label}     [{index}] {} {}",
                                            statement_kind(inner),
                                            statement_detail(inner)
                                        );
                                    }
                                }
                            }
                            aim::ClassElement::Property(property) => {
                                println!(
                                    "{label}   property {} decorators={:?}",
                                    property.key,
                                    property
                                        .decorators
                                        .iter()
                                        .map(|d| d.name.clone())
                                        .collect::<Vec<_>>()
                                )
                            }
                            aim::ClassElement::StaticBlock(block) => {
                                println!("{label}   static block {}", block.body.len())
                            }
                            aim::ClassElement::Accessor(_) => println!("{label}   accessor"),
                        }
                    }
                }
            }
        }

        /// A one-line detail for a statement: the call's callee name and its argument kinds.
        fn statement_detail(statement: &aim::Statement) -> String {
            match statement {
                aim::Statement::Expression(expression) => expression_detail(&expression.expression),
                aim::Statement::If(node) => {
                    let mut names = Vec::new();
                    collect_sequence(&node.consequent, &mut names);
                    format!("if{{{}}}", names.join(","))
                }
                aim::Statement::Declaration(aim::Declaration::Variable(variable)) => format!(
                    "const {}",
                    variable
                        .declarations
                        .iter()
                        .map(|declarator| {
                            let name = match &declarator.binding {
                                aim::BindingPattern::Identifier(name) => name.clone(),
                                _ => "?".to_string(),
                            };
                            let init = declarator
                                .init
                                .as_ref()
                                .map(|init| format!("={}", expression_detail(init)))
                                .unwrap_or_default();
                            format!("{name}{init}")
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                ),
                aim::Statement::Declaration(_) => "declaration".to_string(),
                aim::Statement::Return(node) => format!(
                    "return {}",
                    node.argument
                        .as_ref()
                        .map(expression_detail)
                        .unwrap_or_default()
                ),
                aim::Statement::For(node) => {
                    let mut out = Vec::new();
                    collect_sequence(&node.body, &mut out);
                    format!("for{{{}}}", out.join("; "))
                }
                aim::Statement::ForOf(node) => {
                    let mut out = Vec::new();
                    collect_sequence(&node.body, &mut out);
                    format!("forof{{{}}}", out.join("; "))
                }
                aim::Statement::While(node) => {
                    let mut out = Vec::new();
                    collect_sequence(&node.body, &mut out);
                    format!("while{{{}}}", out.join("; "))
                }
                aim::Statement::Try(node) => {
                    let mut out = Vec::new();
                    collect_sequence(&aim::Statement::Block(node.block.clone()), &mut out);
                    format!("try{{{}}}", out.join("; "))
                }
                aim::Statement::Switch(node) => {
                    let mut out = Vec::new();
                    for case in &node.cases {
                        for inner in &case.statements {
                            out.push(statement_detail(inner));
                        }
                    }
                    format!("switch{{{}}}", out.join("; "))
                }
                aim::Statement::Block(block) => format!(
                    "{{{{{}}}}}",
                    block
                        .statements
                        .iter()
                        .map(statement_detail)
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
                _ => String::new(),
            }
        }

        fn expression_detail(expression: &aim::Expression) -> String {
            use aim::Expression as E;
            match expression {
                E::Call(call) => {
                    let arguments = call
                        .arguments
                        .iter()
                        .map(|argument| match argument {
                            aim::Argument::Expression(expression) => argument_kind(expression),
                            aim::Argument::Spread(_) => "spread".to_string(),
                        })
                        .collect::<Vec<_>>()
                        .join(",");
                    format!("call {}({arguments})", expression_detail(&call.callee))
                }
                E::StaticMember(member) => {
                    format!("{}.{}", expression_detail(&member.object), member.property)
                }
                E::Identifier(identifier) => identifier.name.clone(),
                E::This(_) => "this".to_string(),
                E::Arrow(arrow) => {
                    let body = match &arrow.body {
                        aim::ArrowBody::Block(block) => format!(
                            "{{{}}}",
                            block
                                .statements
                                .iter()
                                .map(statement_detail)
                                .collect::<Vec<_>>()
                                .join("; ")
                        ),
                        aim::ArrowBody::Expression(expression) => expression_detail(expression),
                    };
                    format!("arrow({body})")
                }
                E::Object(object) => {
                    let properties = object
                        .properties
                        .iter()
                        .map(|property| property.key.clone().unwrap_or_default())
                        .collect::<Vec<_>>()
                        .join(",");
                    format!("object{{{properties}}}")
                }
                E::Conditional(node) => format!(
                    "({}?{}:{})",
                    expression_detail(&node.test),
                    expression_detail(&node.consequent),
                    expression_detail(&node.alternate)
                ),
                E::Assignment(node) => {
                    format!("{}=>{}", expression_detail(&node.right), "assigned")
                }
                E::Binary(node) => format!(
                    "{}{}{}",
                    expression_detail(&node.left),
                    node.operator,
                    expression_detail(&node.right)
                ),
                E::New(node) => format!(
                    "new {}({})",
                    expression_detail(&node.callee),
                    node.arguments
                        .iter()
                        .map(argument_kind)
                        .collect::<Vec<_>>()
                        .join(",")
                ),
                E::Array(node) => format!("[{}]", node.elements.len()),
                E::Template(node) => format!("template({})", node.expressions.len()),
                _ => "?".to_string(),
            }
        }

        fn argument_kind(expression: &aim::Expression) -> String {
            use aim::Expression as E;
            match expression {
                E::Object(object) => format!(
                    "object{{{}}}",
                    object
                        .properties
                        .iter()
                        .map(|property| format!(
                            "{}={}",
                            property.key.clone().unwrap_or_default(),
                            property
                                .value
                                .as_ref()
                                .map(argument_kind)
                                .unwrap_or_default()
                        ))
                        .collect::<Vec<_>>()
                        .join(",")
                ),
                E::Arrow(_) => expression_detail(expression),
                E::Call(_) => format!("call:{}", expression_detail(expression)),
                E::StaticMember(_) => format!("member:{}", expression_detail(expression)),
                E::Identifier(identifier) => format!("id:{}", identifier.name),
                E::String(literal) => format!("str:{:?}", literal.value),
                E::Numeric(literal) => format!("num:{}", literal.raw),
                E::Conditional(_) => "conditional".to_string(),
                _ => "?".to_string(),
            }
        }

        /// One top-level statement's AIM variant name, for the class probe.
        fn top_kind(statement: &aim::Statement) -> String {
            match statement {
                aim::Statement::Declaration(aim::Declaration::Class(class)) => {
                    format!("class {}", class.name)
                }
                aim::Statement::Declaration(aim::Declaration::Function(function)) => {
                    format!("function {}", function.name)
                }
                aim::Statement::Declaration(aim::Declaration::Interface(interface)) => {
                    format!("interface {}", interface.name)
                }
                aim::Statement::Declaration(aim::Declaration::Variable(variable)) => {
                    format!("variable {} declarators", variable.declarations.len())
                }
                aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::Import(import)) => {
                    format!(
                        "import [{}] from {}",
                        import
                            .specifiers
                            .iter()
                            .map(|specifier| match specifier {
                                aim::ImportSpecifier::Named { local, .. } => local.clone(),
                                aim::ImportSpecifier::Default { local, .. } => local.clone(),
                                aim::ImportSpecifier::Namespace { local, .. } => local.clone(),
                            })
                            .collect::<Vec<_>>()
                            .join(","),
                        import.source
                    )
                }
                aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(export)) => {
                    match export.declaration.as_deref() {
                        Some(aim::Declaration::Class(class)) => {
                            format!("export class {}", class.name)
                        }
                        Some(_) => "export declaration".to_string(),
                        None => "export named".to_string(),
                    }
                }
                aim::Statement::Expression(_) => "expression".to_string(),
                aim::Statement::If(_) => "if".to_string(),
                _ => "other".to_string(),
            }
        }

        /// The construction sequence a statement block runs: declarations, call callees and
        /// assignments, so two arms' `if` bodies can be compared statement by statement.
        fn collect_sequence(statement: &aim::Statement, out: &mut Vec<String>) {
            match statement {
                aim::Statement::Block(block) => {
                    for inner in &block.statements {
                        collect_sequence(inner, out);
                    }
                }
                aim::Statement::Declaration(aim::Declaration::Variable(variable)) => {
                    for declarator in &variable.declarations {
                        let name = match &declarator.binding {
                            aim::BindingPattern::Identifier(name) => name.clone(),
                            _ => "?".to_string(),
                        };
                        let init = declarator
                            .init
                            .as_ref()
                            .map(|init| format!("={}", expression_detail(init)))
                            .unwrap_or_default();
                        out.push(format!("const {name}{init}"));
                    }
                }
                aim::Statement::Expression(expression) => {
                    out.push(expression_detail(&expression.expression));
                }
                other => out.push(statement_kind(other).to_string()),
            }
        }

        /// The names a statement declares, recursed through blocks and if-statements.
        fn collect_decl_names(statement: &aim::Statement, out: &mut Vec<String>) {
            match statement {
                aim::Statement::Block(block) => {
                    for inner in &block.statements {
                        collect_decl_names(inner, out);
                    }
                }
                aim::Statement::Declaration(aim::Declaration::Variable(variable)) => {
                    for declarator in &variable.declarations {
                        if let aim::BindingPattern::Identifier(name) = &declarator.binding {
                            out.push(name.clone());
                        }
                    }
                }
                _ => {}
            }
        }

        /// One statement's AIM variant name, for the class probe.
        fn statement_kind(statement: &aim::Statement) -> &'static str {
            use aim::Statement as S;
            match statement {
                S::Block(_) => "Block",
                S::Expression(_) => "Expression",
                S::Declaration(_) => "Declaration",
                S::ModuleDeclaration(_) => "ModuleDeclaration",
                S::If(_) => "If",
                S::Return(_) => "Return",
                S::For(_) => "For",
                S::While(_) => "While",
                S::Throw(_) => "Throw",
                S::Try(_) => "Try",
                S::Switch(_) => "Switch",
                _ => "other",
            }
        }

        #[test]
        fn the_direct_expansion_matches_the_expanded_text() {
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
            let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(&root)
                .expect("fixtures")
                .flatten()
                .map(|entry| entry.path())
                .collect();
            entries.sort();
            let opts = TranspileOptions {
                kit_config_dirs: &[],
                project_builders: &[],
                route: None,
            };
            let mut compared = 0usize;
            let mut mismatched: Vec<String> = Vec::new();
            let mut refused: std::collections::BTreeMap<String, usize> =
                std::collections::BTreeMap::new();
            for directory in entries {
                let input = directory.join("input.ets");
                if !input.is_file() {
                    continue;
                }
                let Ok(source) = std::fs::read_to_string(&input) else {
                    continue;
                };
                // The same pre-expansion chain `ets_transpile::prepare` runs: the component route
                // reads the rewritten/masked source in production, so the comparison reads it too.
                let rewritten = crate::build::ets_compile::rewrite_api_available(&source);
                let animated =
                    crate::build::stage::process_ui_syntax::rewrite_animate_to(&rewritten);
                let (masked, _, _) = crate::build::ets_compile::mask_sendable(&animated);
                let (masked, _) = crate::build::ets_compile::mask_concurrent(&masked);
                let source = masked;
                // This fixture's own structs are the components its call sites can name: a
                // `Child({…})` only takes the child path (`child_params` / `link_replacement` /
                // `rewrite_dollar_reads`) when the index knows the declaration. Without the table
                // both arms fell into the built-in `create()` path and the comparison judged a
                // construction production never runs.
                install_fixture_index(&directory, &source);
                let protocol = match crate::build::lower::ui_syntax::route::detect(&source) {
                    crate::build::lower::ui_syntax::route::Route::None => {
                        *refused.entry("no component route".to_string()).or_default() += 1;
                        continue;
                    }
                    crate::build::lower::ui_syntax::route::Route::V1 => V1_PROTOCOL,
                    crate::build::lower::ui_syntax::route::Route::V2 => V2_PROTOCOL,
                };
                let flag_before_text =
                    crate::build::ets::api_available::uses_recycle_render_stack();
                let text = match super::expand_component_file_with(&source, &opts, protocol) {
                    Ok(text) => text,
                    Err(reason) => {
                        *refused.entry(format!("text: {reason}")).or_default() += 1;
                        continue;
                    }
                };
                let Some(text_aim) = crate::build::lower::staged_text::lower(&text) else {
                    *refused
                        .entry("the expanded text does not lower".to_string())
                        .or_default() += 1;
                    continue;
                };
                let flag_before_direct =
                    crate::build::ets::api_available::uses_recycle_render_stack();
                if std::env::var("PROBE_FLAG").is_ok() {
                    eprintln!(
                        "FLAG {} text={flag_before_text} direct={flag_before_direct}",
                        directory
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_default()
                    );
                }
                let direct =
                    match super::aim_expand::expand_component_file_aim(&source, &opts, protocol) {
                        Ok(direct) => direct,
                        Err(reason) => {
                            *refused.entry(reason).or_default() += 1;
                            continue;
                        }
                    };
                compared += 1;
                let expected = abc(&text_aim);
                let actual = abc(&direct);
                if expected != actual {
                    let name = directory
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default();
                    mismatched.push(name.clone());
                }
            }
            // Text-emitter deviations registered against the reference: the **direct** arm matches
            // `golden.ts` for each of these, and the old text emitter does not. They are not direct
            // construction defects, so the gate reports them separately instead of failing on them.
            // Evidence per fixture is in `work/migrate-align/STATE.md` §9.2 (golden line numbers and
            // both arms' shapes). Adding an entry needs a golden citation; removing one means the
            // text emitter caught up.
            const TEXT_ARM_DEVIATIONS: [&str; 5] = [
                // golden.ts:90/100/112/122 — `builder: { builder: () => { … } }` (two levels);
                // the text arm emits `builder: popupContent('hello')` (one level). The extra
                // anonymous sources (flattened_sources 33 vs 29) are the four inner `#builder`
                // arrows, i.e. exactly the four `.bindPopup` sites.
                "bind-popup-global-builder",
                // golden.ts:207/:216 — a nested conditional wraps each branch
                // (`cond ? { builder: () => { MyMenu.call(this) } } : …`); the text arm keeps the
                // whole nested conditional under one `{ builder: … }`.
                "conditional-builder",
                // golden.ts:1646-1651 — `builder: { builder: () => { PopupBuilder.call(this, …) } }`
                // plus the `Gesture.create(GesturePriority.Low) … pop()` expansion; the text arm
                // emits the single-level `builder: PopupBuilder(…)`.
                "configuration-page",
                // golden — `PopupBuilder.call(this, this, PopTips[2], …)`: the text arm forwards the
                // call without the `call(this, this, …)` re-spelling.
                "proxy-group-item",
                // The text arm's frame reads one `wide`+`jmp` pair differently (first diff `ins@77`);
                // the direct arm matches the reference's segment.
                "reusable-guard-boundary",
            ];
            println!(
                "AIM-EXPAND compared={compared} mismatched={} registered={} refused={refused:?}",
                mismatched.len(),
                TEXT_ARM_DEVIATIONS.len()
            );
            for name in mismatched.iter().take(60) {
                println!("  MISMATCH {name}");
            }
            let unregistered: Vec<&String> = mismatched
                .iter()
                .filter(|name| !TEXT_ARM_DEVIATIONS.contains(&name.as_str()))
                .collect();
            // A registered deviation that no longer differs means the text emitter caught up: drop
            // the entry rather than let a stale allowance hide a future regression.
            let healed: Vec<&str> = TEXT_ARM_DEVIATIONS
                .iter()
                .copied()
                .filter(|name| !mismatched.iter().any(|mismatch| mismatch == name))
                .collect();
            println!(
                "AIM-EXPAND unregistered={} healed={healed:?}",
                unregistered.len()
            );
            assert!(compared > 0, "no fixture file was compared");
            assert!(
                unregistered.is_empty(),
                "{} unregistered mismatches: {unregistered:?}",
                unregistered.len()
            );
        }
    }
}
