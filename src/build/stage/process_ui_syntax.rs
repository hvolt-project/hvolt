// process stage: `process_ui_syntax.js` — the file entry: the UI-syntax declarations, the
// assembly order and the `@CustomDialog` construction.
//
// `processUISyntax(sourceText, isEntry, …)` (`process_ui_syntax.js:52`) is the transformer the
// loader registers per file. It owns three things the other stages do not:
//
//   1. the declaration pass — `collectExtend` / `parseStylesNode` / `isExtendFunction` /
//      `globalBuilderParamAssignment` read the `@Extend` / `@Styles` / `@Builder` declarations
//      and their `.attribute()` bodies before anything parses them ([`mask`] below keeps that
//      shape);
//   2. the `@CustomDialog` construction — `createCustomDialogController` (`:219`) appends the
//      owning `this` to the controller's argument list, and
//      `createCustomComponentBuilderArrowFunction` (`:254`) builds the arrow function a
//      controller's `builder:` field receives:
//
//          () => {
//            let jsDialog = new <Cmp>(…);      // JS_DIALOG + createCustomComponentNewExpression
//            jsDialog.setController(<owner>);  // SET_CONTROLLER_METHOD
//            <ViewPU|ViewV2>.create(jsDialog); // createViewCreate
//            let paramsLambda = () => {…};     // assignComponentParams
//            jsDialog.paramsGenerator_ = paramsLambda; // assignmentFunction
//          }
//
//   3. the order the file's statements are emitted in.
//
// `process_component_member.js` holds the *class-side* half of the dialog rule
// ([`super::process_component_member::emit_controller_set`]): this stage builds the call site,
// that stage builds the setter the call site assigns through.

use crate::aim::node as aim;
use crate::build::ets::build_body;
use crate::build::ets::{Builder, ExtendFn, StyleFn};
use crate::build::lex::{matching_delimiter, split_top_level_commas, tokenize, Kind};
use crate::build::stage::pre_define;

/// What one masking pass found in a file.
pub(crate) struct Masked {
    /// The source with every declaration a parser rejects blanked — or, under
    /// [`Growth::Allowed`], with the text the loader generates in its place.
    pub(crate) source: String,
    /// `@Builder` function names: a call to one takes a child block.
    pub(crate) builders: Vec<String>,
    /// `@Builder` / `@LocalBuilder` methods declared inside a struct.
    pub(crate) locals: Vec<String>,
    pub(crate) extends: Vec<ExtendFn>,
    pub(crate) styles: Vec<StyleFn>,
    /// `@AnimatableExtend(Comp) function name(…)` declarations as `(component, property)`.
    /// The attribute list emits a call site for one of these as a bare
    /// `name(args, elmtId, isInitialRender, this)` call, never as `Comp.name(…)`.
    pub(crate) animatable_extends: Vec<(String, String)>,
}

/// The source as a TypeScript parser reads it, **at the source's own offsets**.
///
/// This is the view a reader that reports positions against `source` takes: every declaration a
/// parser rejects is blanked rather than replaced, so an offset in the result is the same byte in
/// `source` and a span taken from a parser over this view can be used to cut `source`. That is
/// the whole reason the two shapes exist ([`Growth`]).
///
/// What the shorter shape costs: the text the loader *generates* is not in it, so a reader of
/// this view cannot judge a generated call — the attribute writes an `@AnimatableExtend` body is
/// expanded into, the `"use concurrent"` directive, the `Context.` receiver a bare `animateTo(…)`
/// takes, the `MutableBuilder` dispatcher, a worker URL's `.js`. None of that is a source
/// declaration, and the reference judges the tree it parsed, never its own output, so nothing a
/// source *says* is lost. A `stateStyles` block is the one place the view also drops something
/// written by hand: it becomes an empty object instead of an object literal holding the same
/// calls, so an attribute named inside it stays invisible to this view. It was invisible before
/// too — a bare `.opacity(0.62)` is not TypeScript — but the object-literal form would have made
/// it readable, and that form is two bytes longer per call.
pub(crate) fn mask_builder_decorators(source: &str) -> Masked {
    mask(source, Growth::Forbidden, true)
}

/// The source with the text the loader generates written into it.
///
/// Same tables as [`mask_builder_decorators`], but this is the **lowering's** text: an
/// `@AnimatableExtend` declaration becomes the function `processAnimatableExtend` builds (74
/// bytes of source become 561 in `fixtures/animatable-extend`), a `@Concurrent` function gains the
/// `"use concurrent"` directive, a bare `animateTo(…)` takes `Context.`, and a worker URL loses
/// its `.ts`. The result is therefore longer (or shorter) than the source, so an offset taken
/// from it is **not** a source offset; the one reader that keeps one
/// (`lower/ets_component.rs`) translates it (`ExtendFn::order` against `source_order`).
pub(crate) fn mask_builder_decorators_with_locals(source: &str) -> Masked {
    mask(source, Growth::Allowed, true)
}

/// The text a masking pass produces, **without** building the six tables (P4 batch 3).
///
/// [`mask_builder_decorators_with_locals`] answers two things in one walk: the text, and the
/// tables describing what it blanked. A reader whose tables come from the typed tree
/// (`lower/ets_component.rs`, `typed_tables`) still needs the text — but not the tables, and
/// their construction is not free: three `parse_attribute_chain` calls read and tokenize a
/// declaration body each. This entry runs the **same edits in the same order** under
/// [`Growth::Allowed`] and stores nothing: the six vectors of what it answers are empty.
///
/// What it is *not*: a shorter walk. The decorator scan decides what to blank and how long the
/// blank is, so it has to run for the text alone; only the table half is dropped.
#[cfg(test)] // kept as the masking pass' own text oracle; the reader no longer asks
pub(crate) fn mask_source_only(source: &str) -> String {
    mask(source, Growth::Allowed, false).source
}

/// The text a masking pass would have written for **one source range** (P4 batch 6).
///
/// A reader that takes its payloads from the source (`ets_component::typed_file`) slices
/// `source[start..end]` and needs exactly what the whole-file masking pass wrote there: an
/// `@AnimatableExtend` declaration replaced by the function it generates, a `@Concurrent`
/// function's `"use concurrent"` directive, a bare `animateTo(…)` rewritten, a worker URL
/// losing its `.ts`, a `stateStyles` block's attribute calls objectified, a decorator blanked.
/// The edits are those of [`mask_edits`] over the **whole** file — its class-body and
/// declaration decisions are the file's, not the fragment's — and only the ones wholly inside
/// the range are applied, so a call site's rewrite never reaches across a statement boundary.
///
/// Only the `syntax` reader asks for it (`lower/ets_component.rs::typed_file`), so the default
/// build does not carry the two functions.
#[cfg(feature = "syntax")]
pub(crate) fn lower_slice(source: &str, start: usize, end: usize) -> String {
    let start = start.min(source.len());
    let end = end.min(source.len()).max(start);
    let edits = lower_slice_edits(source, start, end);
    crate::build::ets_assemble::apply_replacements(&source[start..end], &edits)
}

/// The edits [`lower_slice`] applies, in coordinates **relative to `start`** (P4 batch 7).
///
/// A reader that has to add edits of its own to the same payload
/// (`ets_component::typed_file::Lowering`) takes the masking pass' list rather than the text,
/// so one `apply_replacements` writes the answer: the two edit sets touch disjoint bytes — a
/// decorator or an attribute chain on one side, an argument list's `)` and a child block's `}`
/// on the other — and a list sorted by offset therefore applies them in either order.
#[cfg(feature = "syntax")]
pub(crate) fn lower_slice_edits(
    source: &str,
    start: usize,
    end: usize,
) -> Vec<(usize, usize, String)> {
    let start = start.min(source.len());
    let end = end.min(source.len()).max(start);
    let (edits, _) = mask_edits(source, Growth::Allowed, false);
    edits
        .into_iter()
        .filter(|(from, to, _)| *from >= start && *to <= end)
        .map(|(from, to, text)| (from - start, to - start, text))
        .collect()
}

/// Whether a masking pass may write text of a length other than the source's.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Growth {
    /// A replacement is what it is, so the result may be longer or shorter than the source. Only
    /// the lowering asks for this, and it carries the shift itself.
    Allowed,
    /// Every replacement is as long as what it replaces, so an offset means the same byte on both
    /// sides. A reader that reports a position against `source` needs this.
    Forbidden,
}

fn mask(source: &str, growth: Growth, tables: bool) -> Masked {
    let (edits, masked) = mask_edits(source, growth, tables);
    Masked {
        source: crate::build::ets_assemble::apply_replacements(source, &edits),
        ..masked
    }
}

/// The edits [`mask`] applies, alongside the tables it reads as it walks (P4 batch 6).
///
/// Split out so a reader that takes its text from the **source** (`lower_slice`) can apply the
/// same edits to one range without the whole file's text: the walk is the one that decides what
/// a declaration becomes, and two walks would be two answers.
fn mask_edits(source: &str, growth: Growth, tables: bool) -> (Vec<(usize, usize, String)>, Masked) {
    let tokens = tokenize(source);
    let class_bodies = class_body_ranges(source, &tokens);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut builders = Vec::new();
    let mut locals = Vec::new();
    let mut extends = Vec::new();
    let mut styles = Vec::new();
    let mut animatable_extends: Vec<(String, String)> = Vec::new();

    let mut index = 0usize;
    while index < tokens.len() {
        if !tokens[index].is_punct('@') {
            index += 1;
            continue;
        }
        let Some(name) = tokens.get(index + 1) else {
            break;
        };
        if name.kind != Kind::Ident {
            index += 1;
            continue;
        }
        // The decorator, with its argument list when it has one.
        let mut decorator_end = name.end;
        let mut argument: Option<&str> = None;
        let mut after = index + 2;
        if let Some(open) = tokens.get(after).filter(|t| t.is_punct('(')) {
            if let Some(close) = matching_delimiter(source, open.start) {
                argument = Some(source[open.end..close].trim());
                decorator_end = close + 1;
                after = tokens
                    .iter()
                    .position(|t| t.start > close)
                    .unwrap_or(tokens.len());
            }
        }
        match name.text {
            "Extend" | "Styles" => {
                // 一个 `function` 可以叠着两个装饰器（`@Extend(Text)` 下面是
                // `@AnimatableExtend(Text)`）。这时本装饰器不做声明处理，只把自己抹掉：
                // 留着的话 TS 不接受装饰函数声明，整个文件解析失败
                // （`fixtures/extend-animatable-conflict` 实测 line 3 卡在 `function`）。
                if tokens.get(after).is_some_and(|t| t.is_punct('@')) {
                    edits.push((
                        tokens[index].start,
                        decorator_end,
                        " ".repeat(decorator_end - tokens[index].start),
                    ));
                    index = after;
                    continue;
                }
                let Some(function) = tokens.get(after) else {
                    index = after;
                    continue;
                };
                if function.kind != Kind::Ident || function.text != "function" {
                    // A `@Styles`/`@Extend` *method* of a struct: the body is the same
                    // attribute chain, so it is unparsable for the same reason and is
                    // blanked the same way.
                    if let Some((member_end, member_name, member_params, member_body)) =
                        read_member(source, &tokens, after)
                    {
                        if tables {
                            let chain = parse_attribute_chain(member_body);
                            if name.text == "Extend" {
                                extends.push(ExtendFn {
                                    name: member_name,
                                    comp: argument.unwrap_or_default().to_string(),
                                    params_text: member_params,
                                    body: chain,
                                    // Both read the source here; the reader that parses the
                                    // widened text translates `order` and keeps `source_order`
                                    // for the comment scan (`ets_component::read_component_file`).
                                    order: tokens[index].start,
                                    source_order: tokens[index].start,
                                });
                            } else {
                                // A member `@Styles` belongs to its struct and must not answer
                                // another component's call of the same name
                                // (measured: fixtures/reusable-guard-boundary, `StylesScopeProbe`
                                // expands its own `cardStyle` 11/12, not `StyleProbe`'s 40/20/5).
                                styles.push(StyleFn {
                                    params_text: member_params.clone(),
                                    order: tokens[index].start,
                                    comp: class_bodies
                                        .iter()
                                        .find(|(_, open, end)| {
                                            tokens[index].start > *open
                                                && tokens[index].start < *end
                                        })
                                        .map(|(name, _, _)| name.clone())
                                        .unwrap_or_default(),
                                    name: member_name,
                                    body: chain,
                                });
                            }
                        }
                        edits.push((
                            tokens[index].start,
                            member_end,
                            blank_of(source, tokens[index].start, member_end),
                        ));
                    }
                    index = after;
                    continue;
                }
                let Some((declaration_end, function_name, params_text, body)) =
                    read_function(source, &tokens, after)
                else {
                    index = after;
                    continue;
                };
                if tables {
                    let chain = parse_attribute_chain(body);
                    if name.text == "Extend" {
                        extends.push(ExtendFn {
                            name: function_name,
                            comp: argument.unwrap_or_default().to_string(),
                            params_text,
                            body: chain,
                            // See the member case above: the reader translates `order` into the
                            // coordinates of the text the parser reads.
                            order: tokens[index].start,
                            source_order: tokens[index].start,
                        });
                    } else {
                        // A top-level `@Styles function` is visible to every component in the
                        // file, so it is filed under no owner (measured: `GlobalOnlyProbe`
                        // expands the global body 98/99).
                        styles.push(StyleFn {
                            params_text: String::new(),
                            order: tokens[index].start,
                            comp: String::new(),
                            name: function_name,
                            body: chain,
                        });
                    }
                }
                edits.push((
                    tokens[index].start,
                    declaration_end,
                    blank_of(source, tokens[index].start, declaration_end),
                ));
                index = after;
                while index < tokens.len() && tokens[index].start < declaration_end {
                    index += 1;
                }
            }
            "Builder" | "LocalBuilder" => {
                // Only the decorator is blanked: a `@Builder` function's body is ordinary
                // statements for the parser (its child blocks were rewritten already), and the
                // component reader needs the declaration to record the body it emits.
                // A struct member keeps its decorator for the same reader and is only named
                // here.
                let inside_class = class_bodies.iter().any(|(_, start, end)| {
                    tokens[index].start > *start && tokens[index].start < *end
                });
                if inside_class {
                    if tables {
                        if let Some(member) = struct_member_name(&tokens, after) {
                            if !locals.contains(&member) {
                                locals.push(member);
                            }
                        }
                    }
                } else if let Some(function) = tokens.get(after) {
                    // `@Builder function name` and `@Builder export function name`.
                    let name_at = if function.kind == Kind::Ident && function.text == "function" {
                        after + 1
                    } else if function.kind == Kind::Ident && function.text == "export" {
                        after + 2
                    } else {
                        after + 1
                    };
                    if let Some(name) = tokens.get(name_at) {
                        if tables
                            && name.kind == Kind::Ident
                            && !builders.contains(&name.text.to_string())
                        {
                            builders.push(name.text.to_string());
                        }
                    }
                    edits.push((
                        tokens[index].start,
                        decorator_end,
                        blank_of(source, tokens[index].start, decorator_end),
                    ));
                } else {
                    edits.push((
                        tokens[index].start,
                        decorator_end,
                        blank_of(source, tokens[index].start, decorator_end),
                    ));
                }
                index = after;
            }
            "AnimatableExtend" => {
                // `processAnimatableExtend` keeps the function name, appends `elmtId`,
                // `isInitialRender` and `parent`, and builds the body from the attribute
                // statement. The declaration cannot reach a parser as written (its body is a
                // leading-dot chain), so the whole declaration is replaced by the generated
                // function: the text that follows is ordinary TypeScript, and the statement
                // printer carries it through.
                match read_declaration(source, &tokens, after) {
                    Some((exported, declaration_end, function_name, params_text, body))
                        if argument.is_some_and(|comp| !comp.is_empty()) =>
                    {
                        let comp = argument.unwrap_or_default();
                        if tables
                            && !animatable_extends.iter().any(|(component, property)| {
                                component == comp && property == &function_name
                            })
                        {
                            animatable_extends.push((comp.to_string(), function_name.clone()));
                        }
                        // The lowering writes the function `processAnimatableExtend` builds;
                        // the parser view blanks the declaration instead. The generated body is
                        // seven times the declaration (74 bytes → 561, measured on
                        // `fixtures/animatable-extend`), so it cannot be padded back to the
                        // source's length: left in a view whose offsets are read as the source's,
                        // it pushes every position behind it past the end of `source`
                        // (`end byte index 568 out of bounds for string of length 107`).
                        let replacement = match growth {
                            Growth::Allowed => emit_animatable_extend(
                                exported,
                                comp,
                                &function_name,
                                &params_text,
                                body,
                            ),
                            Growth::Forbidden => {
                                blank_of(source, tokens[index].start, declaration_end)
                            }
                        };
                        edits.push((tokens[index].start, declaration_end, replacement));
                    }
                    _ => {}
                }
                index = after;
            }
            "Concurrent" => {
                // `@Concurrent` marks a function the task pool may run elsewhere; it changes
                // neither the declaration nor a call, and TypeScript accepts no decorator on a
                // function declaration at all. So only the decorator is blanked, in every
                // position it can take: a top-level `function`, a struct/class method, and an
                // arrow-function variable. The declaration that follows is untouched and the
                // emitter carries it over as written.
                edits.push((
                    tokens[index].start,
                    decorator_end,
                    blank_of(source, tokens[index].start, decorator_end),
                ));
                // `processConcurrent` (`process_ui_syntax.js`) prepends the `"use concurrent"`
                // directive to a function *declaration*'s body. A struct method or an
                // arrow-function variable takes no directive: the reference reaches them
                // through paths that never call `processConcurrent`.
                let inside_class = class_bodies.iter().any(|(_, start, end)| {
                    tokens[index].start > *start && tokens[index].start < *end
                });
                // The directive is lowering text: a parser needs no marker (`@Concurrent`
                // changes neither the declaration nor a call), and inserting it moves every
                // position after the body's `{` — the one growing shape that a parser would
                // otherwise have accepted.
                if !inside_class && growth == Growth::Allowed {
                    if let Some(brace) = function_body_brace(source, &tokens, after) {
                        edits.push((
                            tokens[brace].start + 1,
                            tokens[brace].start + 1,
                            format!("\n    \"{}\";", pre_define::CONCURRENT_DIRECTIVE),
                        ));
                    }
                }
                index = after;
            }
            _ => {
                index = after;
            }
        }
    }
    // The same walk also rewrites two call shapes `processUISyntax` handles statement by
    // statement: a bare `animateTo(…)` / `animateToImmediately(…)` call, and the script URL of
    // a `new <namespace>.Worker(…)`.
    // Every call-site rewrite changes the text's length: `Context.` adds eight bytes, the
    // `MutableBuilder` dispatcher many more, and a worker URL loses a `.ts`. None of them is
    // needed to parse (a bare `animateTo(…)` is an ordinary call expression), so the parser view
    // skips them.
    if growth == Growth::Allowed {
        edits.extend(call_site_rewrites(source, &tokens));
    }
    edits.extend(state_styles_rewrites(source, &tokens, growth));
    (
        edits,
        Masked {
            source: String::new(),
            builders,
            locals,
            extends,
            styles,
            animatable_extends,
        },
    )
}

/// `.stateStyles({ pressed: { .opacity(0.62) } })`: the block after a state name is a list of bare
/// attribute calls, which only the loader's parser accepts.
///
/// The block has to change for either reader. The lowering rewrites each call into an object
/// field (`opacity: (0.62)`) so the emitter can read the attribute back out of it; the parser
/// view blanks it to an empty object, which says the same thing to a parser and keeps the length
/// (`.opacity(0.62)` → `opacity: (0.62)` is two bytes longer, and a block can hold many calls).
pub(crate) fn state_styles_rewrites(
    source: &str,
    tokens: &[crate::build::lex::Token],
    growth: Growth,
) -> Vec<(usize, usize, String)> {
    let mut edits = Vec::new();
    for index in 0..tokens.len() {
        // `.stateStyles`
        if !tokens[index].is_punct('.') {
            continue;
        }
        let Some(name) = tokens.get(index + 1) else {
            continue;
        };
        if name.kind != crate::build::lex::Kind::Ident
            || &source[name.start..name.end] != "stateStyles"
        {
            continue;
        }
        let Some(open) = tokens.get(index + 2).filter(|t| t.is_punct('(')) else {
            continue;
        };
        let Some(close) = crate::build::lex::matching_delimiter(source, open.start) else {
            continue;
        };
        // Inside the argument object, every `{ … }` that follows a state name is a call list.
        let mut cursor = open.end;
        while cursor < close {
            let Some(brace) = source[cursor..close].find('{').map(|at| cursor + at) else {
                break;
            };
            let Some(end) = crate::build::lex::matching_delimiter(source, brace) else {
                break;
            };
            // Keep the braces themselves; the body becomes an object literal that says the same
            // thing: `.opacity(0.62)` is not TypeScript, `opacity: (0.62)` is, and the emitter
            // reads it back to write the attribute. Blanking it instead left `stateStyles({})`
            // in the output, with every state's attributes gone (measured:
            // fixtures/state-style-lowering `Index.ts`).
            let inner = &source[brace + 1..end];
            let replacement = match growth {
                Growth::Allowed => attribute_chain_object(inner),
                Growth::Forbidden => Some(blank_of(source, brace + 1, end)),
            };
            match replacement {
                Some(replacement) => {
                    edits.push((brace + 1, end, replacement));
                    cursor = end + 1;
                }
                None => cursor = brace + 1,
            }
        }
    }
    edits
}

// The `@AnimatableExtend` table of the file currently being lowered.
//
// `process_component_build::emit_attribute_list` receives the `@Extend` table through its
// callers but never the file itself, and the attribute list is the one place that has to tell
// an animatable call site from an instance attribute write. The build lowers one file at a
// time and the table is published when that file's `ComponentFile` is built
// (`read_component_file`), immediately before the file is emitted, so a thread-local is the
// narrowest place to carry it without threading a fourth table through every emit function.
thread_local! {
    static ANIMATABLE_EXTENDS: std::cell::RefCell<Vec<(String, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Publish one file's `@AnimatableExtend` declarations as `(component, property)` pairs.
pub(crate) fn set_animatable_extends(entries: &[(String, String)]) {
    ANIMATABLE_EXTENDS.with(|cell| {
        let mut table = cell.borrow_mut();
        table.clear();
        table.extend_from_slice(entries);
    });
}

/// Whether `(component, property)` came from an `@AnimatableExtend` declaration.
pub(crate) fn is_animatable_extend(component: &str, property: &str) -> bool {
    ANIMATABLE_EXTENDS.with(|cell| {
        cell.borrow()
            .iter()
            .any(|(comp, prop)| comp == component && prop == property)
    })
}

/// The byte ranges of every `class { … }` body, outermost only.
fn class_body_ranges(
    source: &str,
    tokens: &[crate::build::lex::Token<'_>],
) -> Vec<(String, usize, usize)> {
    let mut ranges = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        // The masking pass runs before `struct` is spelled `class`, so both declare a body.
        if token.kind != Kind::Ident || !matches!(token.text, "class" | "struct") {
            continue;
        }
        // The name is the identifier right after the keyword (`struct Foo` / `struct Foo
        // extends Bar`); it is what a `@Styles` member is filed under.
        let name = tokens
            .get(index + 1)
            .filter(|next| next.kind == Kind::Ident)
            .map(|next| next.text.to_string())
            .unwrap_or_default();
        let Some(open) = tokens.iter().skip(index + 1).find(|t| t.is_punct('{')) else {
            continue;
        };
        let Some(end) = matching_delimiter(source, open.start) else {
            continue;
        };
        ranges.push((name, open.start, end));
    }
    ranges
}

/// The name of the member a pair of decorators belongs to, skipping further decorators.
fn struct_member_name(tokens: &[crate::build::lex::Token<'_>], mut index: usize) -> Option<String> {
    while index < tokens.len() {
        let token = &tokens[index];
        if token.is_punct('@') {
            index += 2;
            if tokens.get(index).is_some_and(|t| t.is_punct('(')) {
                index += 1;
                let mut depth = 1;
                while index < tokens.len() && depth > 0 {
                    if tokens[index].is_punct('(') {
                        depth += 1;
                    } else if tokens[index].is_punct(')') {
                        depth -= 1;
                    }
                    index += 1;
                }
            }
            continue;
        }
        if matches!(
            token.text,
            "private" | "public" | "protected" | "readonly" | "static"
        ) {
            index += 1;
            continue;
        }
        return (token.kind == Kind::Ident).then(|| token.text.to_string());
    }
    None
}

/// The `function` declaration after a decorator, with the `export` modifier it may carry.
fn read_declaration<'a>(
    source: &'a str,
    tokens: &[crate::build::lex::Token<'a>],
    mut at: usize,
) -> Option<(bool, usize, String, String, &'a str)> {
    let mut exported = false;
    loop {
        let token = tokens.get(at)?;
        if token.kind != Kind::Ident {
            return None;
        }
        match token.text {
            "function" => break,
            "export" => {
                exported = true;
                at += 1;
            }
            "async" | "default" => at += 1,
            _ => return None,
        }
    }
    let (end, name, params_text, body) = read_function(source, tokens, at)?;
    Some((exported, end, name, params_text, body))
}

/// The `function` declaration that starts at `at`, read as a whole.
fn read_function<'a>(
    source: &'a str,
    tokens: &[crate::build::lex::Token<'a>],
    at: usize,
) -> Option<(usize, String, String, &'a str)> {
    let function = tokens.get(at)?;
    let name = tokens.get(at + 1)?;
    if name.kind != Kind::Ident {
        return None;
    }
    let open = tokens.iter().skip(at + 2).find(|t| t.is_punct('('))?;
    let close = matching_delimiter(source, open.start)?;
    // `)` 与函数体之间可以有返回类型注解（`function f(x: number): void {}`）。原来只认紧跟
    // 的 `{`，带返回类型的声明读不出来，`@AnimatableExtend` 因此整段不替换、留在源码里，
    // 而 TS 不接受装饰函数声明，整个文件解析失败（`fixtures/extend-animatable-conflict`
    // 实测卡在 `function` 这个 token）。碰到 `;`/`}` 说明越过了语句边界，仍然放弃。
    let mut cursor = tokens.iter().position(|t| t.start > close)?;
    let brace = loop {
        let token = tokens.get(cursor)?;
        if token.is_punct('{') {
            break token;
        }
        if token.is_punct(';') || token.is_punct('}') {
            return None;
        }
        cursor += 1;
    };
    let body_end = matching_delimiter(source, brace.start)?;
    let params_text = source[open.end..close].trim().to_string();
    let body = &source[brace.end..body_end];
    (function.kind == Kind::Ident).then(|| (body_end + 1, name.text.to_string(), params_text, body))
}

/// The method declaration that starts at `at`, read as a whole.
fn read_member<'a>(
    source: &'a str,
    tokens: &[crate::build::lex::Token<'a>],
    at: usize,
) -> Option<(usize, String, String, &'a str)> {
    let name = tokens.get(at)?;
    if name.kind != Kind::Ident {
        return None;
    }
    let open = tokens.iter().skip(at + 1).find(|t| t.is_punct('('))?;
    let close = matching_delimiter(source, open.start)?;
    let brace = tokens.iter().find(|t| t.start > close)?;
    if !brace.is_punct('{') {
        return None;
    }
    let body_end = matching_delimiter(source, brace.start)?;
    Some((
        body_end + 1,
        name.text.to_string(),
        source[open.end..close].trim().to_string(),
        &source[brace.end..body_end],
    ))
}

/// `.fontSize(12).fontFamily('mono')` → `[("fontSize", ["12"]), ("fontFamily", ["'mono'"])]`.
fn parse_attribute_chain(body: &str) -> Vec<(String, Vec<String>)> {
    let tokens = tokenize(body);
    let mut chain = Vec::new();
    let mut index = 0usize;
    while index < tokens.len() {
        if !tokens[index].is_punct('.') {
            index += 1;
            continue;
        }
        let Some(name) = tokens.get(index + 1) else {
            break;
        };
        if name.kind != Kind::Ident {
            index += 1;
            continue;
        }
        let Some(open) = tokens.get(index + 2).filter(|t| t.is_punct('(')) else {
            index += 1;
            continue;
        };
        let Some(close) = matching_delimiter(body, open.start) else {
            break;
        };
        let args = split_top_level_commas(&body[open.end..close]);
        chain.push((
            name.text.to_string(),
            args.into_iter()
                .map(|arg| arg.trim().to_string())
                .filter(|arg| !arg.is_empty())
                .collect(),
        ));
        index = tokens
            .iter()
            .position(|t| t.start > close)
            .unwrap_or(tokens.len());
    }
    chain
}

/// The blank that stands in for a masked declaration between `start` and `end`.
///
/// Spaces of the same width hold every offset where it was, and the line breaks stay line
/// breaks: the masked text is the coordinate system the rest of the lowering reads positions
/// from (`build_body_line`, `build_body::parse`'s node lines, `line_column`), so a declaration
/// masked over several lines must not shift the lines below it. A `@Extend(Row)` written with
/// its attribute chain on eight lines erased seven line breaks, and every later position in
/// clashbox's `entry/components/Common/Common.ets` came out seven lines short (measured
/// 2026-11-07).
/// `.opacity(0.62).width(10)` as an object literal: `opacity: (0.62), width: (10)`.
///
/// Only a body that starts with a call is rewritten; an object literal a project wrote itself
/// (`{ opacity: 0.5 }`) is left alone. `None` when the body is anything else, so the caller
/// keeps its blank.
fn attribute_chain_object(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if !trimmed.starts_with('.') {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        if !chars[index].is_whitespace() && chars[index] != '.' {
            return None;
        }
        while index < chars.len() && chars[index].is_whitespace() {
            index += 1;
        }
        if index >= chars.len() {
            break;
        }
        if chars[index] != '.' {
            return None;
        }
        index += 1;
        let start = index;
        while index < chars.len() && (chars[index].is_alphanumeric() || chars[index] == '_') {
            index += 1;
        }
        if index == start {
            return None;
        }
        let name: String = chars[start..index].iter().collect();
        if index >= chars.len() || chars[index] != '(' {
            return None;
        }
        let mut depth = 0usize;
        let args_start = index + 1;
        while index < chars.len() {
            match chars[index] {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            index += 1;
        }
        if index >= chars.len() {
            return None;
        }
        let args: String = chars[args_start..index].iter().collect();
        out.push(format!("{name}: ({args})"));
        index += 1;
    }
    if out.is_empty() {
        None
    } else {
        Some(out.join(", "))
    }
}

fn blank_of(source: &str, start: usize, end: usize) -> String {
    let end = end.min(source.len());
    let start = start.min(end);
    // Byte for byte, so a multi-byte character in the masked declaration keeps its width: the
    // replacement is read by offsets that were measured on the source.
    let bytes: Vec<u8> = source.as_bytes()[start..end]
        .iter()
        .map(|byte| match byte {
            b'\n' | b'\r' => *byte,
            _ => b' ',
        })
        .collect();
    String::from_utf8(bytes).expect("a blank of spaces and line breaks")
}

/// The `{` token that opens the body of the `function` declaration after a decorator.
///
/// `processConcurrent` runs only on a `FunctionDeclaration`; the modifiers sit between the
/// decorator and the keyword (`export`), and the body is the first `{` after the parameter
/// list. A decorator followed by a method, a variable or a class name returns `None`.
fn function_body_brace(
    source: &str,
    tokens: &[crate::build::lex::Token<'_>],
    mut at: usize,
) -> Option<usize> {
    while let Some(token) = tokens.get(at) {
        if token.kind == Kind::Ident {
            match token.text {
                "function" => break,
                "export" | "default" | "async" => {
                    at += 1;
                    continue;
                }
                _ => return None,
            }
        }
        return None;
    }
    let open = tokens.iter().skip(at).find(|t| t.is_punct('('))?;
    let close = matching_delimiter(source, open.start)?;
    let brace = tokens
        .iter()
        .position(|t| t.start > close && t.is_punct('{'))?;
    (brace > at).then_some(brace)
}

/// `processAnimateToOrImmediately` for every `.ets` file, not only a component one.
///
/// `ets-loader/lib/process_ui_syntax.js` exports `processAnimateToOrImmediately` and calls it from
/// its main visitor, so a bare `animateTo(…)` becomes `Context.animateTo(…)` for every source file
/// it transforms. The component route in this crate already does it inside `mask`; a plain module
/// did not, and the call reached the device as an undefined name.
pub(crate) fn rewrite_animate_to(source: &str) -> String {
    let tokens = crate::build::lex::tokenize(source);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != Kind::Ident || !pre_define::ATTRIBUTE_ANIMATETO_SET.contains(&token.text) {
            continue;
        }
        let previous = index.checked_sub(1).map(|i| &tokens[i]);
        let member = previous.is_some_and(|p| p.is_punct('.'));
        let declaration = previous.is_some_and(|p| p.kind == Kind::Ident && p.text == "function");
        let Some(open) = tokens.get(index + 1).filter(|t| t.is_punct('(')) else {
            continue;
        };
        if member || declaration {
            continue;
        }
        let Some(close) = crate::build::lex::matching_delimiter(source, open.start) else {
            continue;
        };
        let after = tokens.iter().find(|t| t.start > close);
        if after.is_some_and(|t| t.is_punct('{') || t.is_punct(':')) {
            continue;
        }
        edits.push((
            token.start,
            token.end,
            format!("{}.{}", pre_define::GLOBAL_CONTEXT, token.text),
        ));
    }
    if edits.is_empty() {
        return source.to_string();
    }
    edits.sort_by_key(|(start, _, _)| *start);
    let mut out = String::with_capacity(source.len() + edits.len() * 8);
    let mut prev = 0usize;
    for (start, end, text) in edits {
        out.push_str(&source[prev..start]);
        out.push_str(&text);
        prev = end;
    }
    out.push_str(&source[prev..]);
    out
}

/// The call-site rewrites `processUISyntax` applies while it walks a file.
///
/// * `processAnimateToOrImmediately`: a bare `animateTo(…)` / `animateToImmediately(…)` call
///   becomes `Context.animateTo(…)`. A member call (`this.animateTo(…)`) and a declaration are
///   left alone: only a `CallExpression` whose callee is an identifier is rewritten.
/// * `processWorker`: the script URL of `new <namespace>.Worker('…')` loses its `.ts` suffix.
pub(crate) fn call_site_rewrites(
    source: &str,
    tokens: &[crate::build::lex::Token<'_>],
) -> Vec<(usize, usize, String)> {
    let mut edits = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != Kind::Ident {
            continue;
        }
        if pre_define::ATTRIBUTE_ANIMATETO_SET.contains(&token.text) {
            let previous = index.checked_sub(1).map(|i| &tokens[i]);
            let member = previous.is_some_and(|p| p.is_punct('.'));
            let declaration =
                previous.is_some_and(|p| p.kind == Kind::Ident && p.text == "function");
            let Some(open) = tokens.get(index + 1).filter(|t| t.is_punct('(')) else {
                continue;
            };
            if member || declaration {
                continue;
            }
            let Some(close) = matching_delimiter(source, open.start) else {
                continue;
            };
            // A method or function named `animateTo` ends its signature with `{` or `:`; only
            // a call expression takes `&`/`;`/`)`/… after its argument list.
            let after = tokens.iter().find(|t| t.start > close);
            let signature = after.is_some_and(|t| t.is_punct('{') || t.is_punct(':'));
            if signature {
                continue;
            }
            edits.push((
                token.start,
                token.end,
                format!("{}.{}", pre_define::GLOBAL_CONTEXT, token.text),
            ));
        }
        // `<receiver>.builder(args)` on a `MutableBuilder` field is not a method call: the
        // reference hands the value and the arguments to the runtime dispatcher, so
        // `this.mb.builder(7)` becomes `this.mb._dispatchBuilder.bind(this)(() => this.mb, 7)`
        // (fixtures/r01-mutable-builder-prop golden 46).
        if token.kind == Kind::Ident && token.text == "builder" {
            let Some(dot) = index.checked_sub(1).map(|i| &tokens[i]) else {
                continue;
            };
            if !dot.is_punct('.') {
                continue;
            }
            let Some(field) = index.checked_sub(2).map(|i| &tokens[i]) else {
                continue;
            };
            if field.kind != Kind::Ident {
                continue;
            }
            let Some(this_dot) = index.checked_sub(3).map(|i| &tokens[i]) else {
                continue;
            };
            let Some(this_kw) = index.checked_sub(4).map(|i| &tokens[i]) else {
                continue;
            };
            if this_kw.kind != Kind::Ident || this_kw.text != "this" || !this_dot.is_punct('.') {
                continue;
            }
            // Only a field declared `MutableBuilder<…>` takes the dispatcher spelling.
            let declaration = format!("{}: MutableBuilder", field.text);
            if !source.contains(&declaration) {
                continue;
            }
            let Some(open) = tokens.get(index + 1).filter(|t| t.is_punct('(')) else {
                continue;
            };
            let Some(close) = matching_delimiter(source, open.start) else {
                continue;
            };
            let arguments = source[open.end..close].trim();
            let receiver = format!("this.{}", field.text);
            let replacement = if arguments.is_empty() {
                format!("{receiver}._dispatchBuilder.bind(this)(() => {receiver})")
            } else {
                format!("{receiver}._dispatchBuilder.bind(this)(() => {receiver}, {arguments})")
            };
            edits.push((this_kw.start, close + 1, replacement));
            continue;
        }
        if token.text == "new" {
            let previous = index.checked_sub(1).map(|i| &tokens[i]);
            if previous.is_some_and(|p| p.is_punct('.')) {
                continue;
            }
            if let Some(edit) = worker_script_url(tokens, index) {
                edits.push(edit);
            }
        }
    }
    edits
}

/// The string argument of `new <namespace>.Worker('…')`, with its `.ts` suffix rewritten.
fn worker_script_url(
    tokens: &[crate::build::lex::Token<'_>],
    at: usize,
) -> Option<(usize, usize, String)> {
    let mut index = at + 1;
    while let Some(token) = tokens.get(index) {
        if token.is_punct('(') {
            let name = tokens.get(index.checked_sub(1)?)?;
            let dot = tokens.get(index.checked_sub(2)?)?;
            if name.kind != Kind::Ident
                || name.text != pre_define::WORKER_OBJECT
                || !dot.is_punct('.')
            {
                return None;
            }
            let argument = tokens.get(index + 1)?;
            if argument.kind != Kind::Str {
                return None;
            }
            let raw = argument.text;
            let quote = raw.chars().next()?;
            let quote_len = quote.len_utf8();
            if raw.len() < 3 || !raw.ends_with(quote) {
                return None;
            }
            let inner = &raw[quote_len..raw.len() - quote_len];
            let stem = inner.strip_suffix(".ts")?;
            return Some((
                argument.start,
                argument.end,
                format!("{quote}{stem}.js{quote}"),
            ));
        }
        // An operator before the constructor call means this `new` owns a different shape.
        if token.is_punct(';') || token.is_punct('=') || token.is_punct(',') {
            return None;
        }
        index += 1;
    }
    None
}

/// `@Extend(Text) function mono(size) { .fontFamily('mono') }`
/// → `function __Text__mono(size) { Text.fontFamily('mono'); }`
pub(crate) fn emit_extend(extend: &ExtendFn) -> String {
    let mut out = format!(
        "function __{}__{}({}): void {{\n",
        extend.comp, extend.name, extend.params_text
    );
    for (attribute, args) in &extend.body {
        out.push_str(&format!(
            "    {}.{}({});\n",
            extend.comp,
            attribute,
            args.join(", ")
        ));
    }
    out.push_str("}\n");
    out
}

/// `@AnimatableExtend(Text) function animWidth(width: number) { .width(width) }`
/// → `function animWidth(width: number, elmtId, isInitialRender, parent): void { … }`
///
/// `processAnimatableExtend` (`process_ui_syntax.js`) keeps the name and appends the three
/// parameters, then writes `createAnimatableBody`: the first-render branch registers the
/// property through `<Comp>.createAnimatableProperty(…)` — its callback records the frame and
/// writes the attribute statements — and the else branch calls
/// `<Comp>.updateAnimatableProperty(…)`. The attribute statements are repeated after the
/// registration because `createAnimatableBody` appends `...a` to the then-block.
pub(crate) fn emit_animatable_extend(
    exported: bool,
    comp: &str,
    name: &str,
    params_text: &str,
    body: &str,
) -> String {
    let params_text = params_text.trim();
    let names: Vec<String> = crate::build::lex::split_top_level_commas(params_text)
        .iter()
        .filter_map(|param| parameter_name(param))
        .collect();
    let chain = parse_attribute_chain(body);
    let mut out = String::new();
    if exported {
        out.push_str("export ");
    }
    let params = if params_text.is_empty() {
        format!(
            "{elmt_id}, {is_initial_render}, {parent}",
            elmt_id = pre_define::ELMTID,
            is_initial_render = pre_define::ISINITIALRENDER,
            parent = pre_define::COMPONENT_CONSTRUCTOR_PARENT,
        )
    } else {
        format!(
            "{params_text}, {elmt_id}, {is_initial_render}, {parent}",
            elmt_id = pre_define::ELMTID,
            is_initial_render = pre_define::ISINITIALRENDER,
            parent = pre_define::COMPONENT_CONSTRUCTOR_PARENT,
        )
    };
    out.push_str(&format!("function {name}({params}): void {{\n"));
    if chain.is_empty() {
        out.push_str("}\n");
        return out;
    }
    let attribute_writes = |indent: &str| {
        let mut text = String::new();
        for (attribute, args) in &chain {
            text.push_str(&format!(
                "{indent}{comp}.{attribute}({});\n",
                args.join(", ")
            ));
        }
        text
    };
    out.push_str(&format!("    if ({}) {{\n", pre_define::ISINITIALRENDER));
    out.push_str(&format!(
        "        {comp}.{create}(\"{name}\"",
        create = pre_define::CREATE_ANIMATABLE_PROPERTY,
    ));
    for param in &names {
        out.push_str(&format!(", {param}"));
    }
    out.push_str(&format!(", ({params_text}) => {{\n"));
    out.push_str(&format!(
        "            {}.{}({});\n",
        pre_define::VIEW_STACK_PROCESSOR,
        pre_define::STARTGETACCESSRECORDINGFOR,
        pre_define::ELMTID
    ));
    out.push_str(&format!(
        "            {}.{}(\"{comp}\", {});\n",
        pre_define::VIEW_STACK_PROCESSOR,
        pre_define::GET_AND_PUSH_FRAME_NODE,
        pre_define::ELMTID
    ));
    out.push_str(&attribute_writes("            "));
    out.push_str(&format!(
        "            {}.{}();\n",
        pre_define::VIEW_STACK_PROCESSOR,
        pre_define::STOPGETACCESSRECORDING
    ));
    out.push_str(&format!(
        "            {}.{}({});\n",
        pre_define::COMPONENT_CONSTRUCTOR_PARENT,
        pre_define::FINISH_UPDATE_FUNC,
        pre_define::ELMTID
    ));
    out.push_str("        });\n");
    out.push_str(&attribute_writes("        "));
    out.push_str("    }\n    else {\n");
    out.push_str(&format!(
        "        {comp}.{update}(\"{name}\"",
        update = pre_define::UPDATE_ANIMATABLE_PROPERTY,
    ));
    for param in &names {
        out.push_str(&format!(", {param}"));
    }
    out.push_str(");\n    }\n}\n");
    out
}

/// `@Builder function badge(x) { Text(x) }`
/// → `function badge(x) { this.observeComponentCreation2(…); … }`
///
/// The body is emitted against the file's own tables. `EXTEND_ATTRIBUTE` and
/// `GLOBAL_STYLE_FUNCTION` are filled per file (`isExtendFunctionNode`,
/// `process_component_build.js`), and a `@Builder function` is a free function: it sees every
/// `@Extend` the file declares and the `@Styles function`s no struct owns, even though it
/// belongs to none of them. Without the tables a `.fancy(…)` written in a builder body falls
/// through to a plain attribute write (`Text.fancy(…)`) instead of the generated helper
/// (`__Text__fancy(…)`), which is what the reference emits (measured: `@mcui/mccharts`
/// `pageView/Tooltip.ts`, whose `globalBuilder` calls the file's `@Extend(Text) fancy`).
pub(crate) fn emit_builder(
    builder: &Builder,
    builders: &[Builder],
    extends: &[ExtendFn],
    styles: &[StyleFn],
) -> Result<String, String> {
    let mut out = String::new();
    // The comment block above the declaration is printed over the emitted signature, ahead of
    // its `export` (measured: `fixtures/declaration-comments`).
    for comment in &builder.comment {
        out.push_str(comment);
        out.push('\n');
    }
    if builder.is_export {
        out.push_str("export ");
    }
    // A builder renders into its caller's view stack, so the reference takes the parent as a
    // trailing parameter and hands it to every child construction inside the body
    // (`parent ? parent : this`). The declared parameter names stay as written — `ConnectBuilder`
    // is emitted as `export function ConnectBuilder(name: string, param: Object, parent = null)`
    // from `export function ConnectBuilder(name: string, param: Object)`.
    let declared = params_text(&builder.params);
    let params = if declared.is_empty() {
        "parent = null".to_string()
    } else {
        format!("{declared}, parent = null")
    };
    out.push_str(&format!("function {}({params}) {{\n", builder.name));
    let body = builder.body.clone();
    // `parent` is a parameter here, not the `const parent` a `@LocalBuilder` declares, so only
    // the receiver changes.
    let _parent = crate::build::stage::process_component_build::GlobalBuilderScope::enter();
    match build_body::typed_ui::body_items(&body, 1) {
        Some(items) => {
            let mut body = String::new();
            build_body::emit(&items, &mut body, "    ", builders, extends, styles);
            out.push_str(&capture_single_parameter(builder, &body));
        }
        None => {
            // A body the walker cannot read is emitted as written: a wrong shape here would be
            // worse than an unrendered block.
            for line in builder.body.lines() {
                out.push_str("    ");
                out.push_str(line.trim_start());
                out.push('\n');
            }
        }
    }
    out.push_str("}\n");
    Ok(out)
}

/// `parseGlobalBuilderParams` (process_component_build.js) records a `firstParam` only when the
/// builder declares **one** parameter, and that parameter is what the body carries across a
/// re-render:
///
/// ```js
/// const __text__ = text;
/// (parent ? parent : this).observeComponentCreation2((elmtId, isInitialRender, text = __text__) => { … });
/// ```
///
/// `forkBuilderParamNode` writes the `const`, and `createComponentCreationArrowParams` /
/// `createCustomComponentNewExpression` add the third arrow parameter. A builder with two or
/// more parameters gets neither (`ConnectBuilder(name: string, param: Object)`), which is why
/// only the single-parameter case renames anything.
/// `parseGlobalBuilderParams` reads the parameter's *name node*, not its written text: a
/// `text?: string` parameter still names `text`, and the capture below has to be spelled
/// `const __text__ = text;`. The annotation, the optional marker and a default value are not
/// part of the name.
fn parameter_name(param: &str) -> Option<String> {
    let head = param.split([':', '=']).next()?.trim();
    let head = head
        .trim_start_matches("...")
        .trim()
        .trim_end_matches('?')
        .trim();
    (!head.is_empty()
        && head
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$'))
    .then(|| head.to_string())
}

fn capture_single_parameter(builder: &Builder, body: &str) -> String {
    // `parseGlobalBuilderParams` requires exactly one parameter (`1 === e.length`); a builder
    // with two keeps both names as written and gets no capture.
    if builder.params.len() != 1 {
        return body.to_string();
    }
    let Some(name) = builder
        .params
        .as_slice()
        .first()
        .and_then(|param| parameter_name(param))
    else {
        return body.to_string();
    };
    let mut out = format!("    const __{name}__ = {name};\n");
    // `createItemCreationArgs` appends the captured name to the `itemCreation(…)` call a deep
    // render starts with, the same way `createComponentCreationArrowParams` appends it to the
    // arrow parameters.
    out.push_str(
        &body
            .replace(
                "(elmtId, isInitialRender) =>",
                &format!("(elmtId, isInitialRender, {name} = __{name}__) =>"),
            )
            .replace(
                "itemCreation(elmtId, isInitialRender);",
                &format!("itemCreation(elmtId, isInitialRender, {name});"),
            ),
    );
    out
}

/// `true` when the parameter's type text carries a default initializer: a top-level `=` that is
/// not the arrow of a function type (`=>`). `size: number = 1` is a default; `onClose: () => void`
/// and `(index: number) => void` are types.
fn has_default_initializer(type_text: &str) -> bool {
    let bytes = type_text.as_bytes();
    let mut depth = 0i32;
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            // `=>` is an arrow type; anything else is a default.
            b'=' if depth <= 0 && bytes.get(index + 1) != Some(&b'>') => return true,
            _ => {}
        }
    }
    false
}

fn params_text(params: &[String]) -> String {
    params.join(", ")
}

// ── declaration masking ────────────────────────────────────────────────────────────
// Blanking the declarations no JavaScript parser accepts.
//
// Five ArkTS constructs are not TypeScript at all: a `@Styles` or `@Extend` function whose body
// is an attribute chain (`.width(10)`), a `@Builder` function whose body is a UI block, the
// `@Builder` decorator on a struct method, `@Concurrent` (which TypeScript allows on no function
// declaration at all) and `@AnimatableExtend`, whose body is the same attribute chain. What
// cannot reach the parser is replaced by spaces of the same length in the **parser view**
// ([`mask_builder_decorators`]): every span measured afterwards still points at the text it came
// from, and the declarations are re-emitted from the tables built here. `@Concurrent` is the one
// whose declaration survives — only the decorator is blanked, because the marker changes neither
// the declaration nor a call site.
//
// The **lowering view** ([`mask_builder_decorators_with_locals`]) writes more: the function
// `processAnimatableExtend` builds in place of an `@AnimatableExtend` declaration, the
// `"use concurrent"` directive inside a `@Concurrent` function's body, `Context.` on a bare
// `animateTo(…)`, the `MutableBuilder` dispatcher, a worker URL without `.ts`, and a `stateStyles`
// block as an object literal. Those change the text's length, so only the lowering may take
// offsets from that view.

#[cfg(test)]
mod mask_tests {
    use super::*;

    /// A `@Styles` function is blanked and its chain is kept for inlining.
    #[test]
    fn a_styles_function_is_blanked_and_its_chain_kept() {
        let src = "@Styles\nfunction card() {\n  .width('100%')\n}\nconst x = 1;\n";
        let masked = mask_builder_decorators(src);
        assert!(!masked.source.contains("@Styles"), "{}", masked.source);
        assert!(!masked.source.contains(".width"), "{}", masked.source);
        assert!(masked.source.contains("const x = 1;"), "{}", masked.source);
        assert_eq!(masked.styles.len(), 1);
        assert_eq!(masked.styles[0].name, "card");
        assert_eq!(masked.styles[0].body[0].0, "width");
        assert_eq!(masked.styles[0].body[0].1, vec!["'100%'".to_string()]);
        assert_eq!(masked.source.len(), src.len(), "the mask keeps the length");
    }

    /// A declaration masked over several lines keeps the lines it spanned: the masked text is
    /// where the lowering reads positions from, so a shorter line count would move every
    /// position below it (`Common.ets`'s eight-line `@Extend(Row)` cost seven lines).
    #[test]
    fn a_masked_declaration_keeps_its_line_breaks() {
        let src = "@Extend(Row)\nfunction RowStyle() {\n  .width('100%')\n  .borderRadius(20)\n}\n\n@Component\nstruct Card {\n  build() {\n    Text('x')\n  }\n}\n";
        let masked = mask_builder_decorators(src);
        assert_eq!(masked.source.len(), src.len(), "the mask keeps the length");
        assert_eq!(
            masked.source.matches('\n').count(),
            src.matches('\n').count(),
            "the mask keeps the line breaks: {}",
            masked.source
        );
        assert!(
            masked
                .source
                .ends_with("struct Card {\n  build() {\n    Text('x')\n  }\n}\n"),
            "{}",
            masked.source
        );
    }

    /// An `@Extend` function records the component it extends and its parameter list.
    #[test]
    fn an_extend_function_records_its_component() {
        let src = "@Extend(Text)\nfunction mono(size: number) {\n  .fontFamily('mono')\n}\n";
        let masked = mask_builder_decorators(src);
        assert_eq!(masked.extends.len(), 1);
        assert_eq!(masked.extends[0].comp, "Text");
        assert_eq!(masked.extends[0].name, "mono");
        assert_eq!(masked.extends[0].params_text, "size: number");
    }

    /// `@AnimatableExtend` is replaced by the function `processAnimatableExtend` builds: the
    /// name stays, three parameters are appended, and the body branches on `isInitialRender`.
    #[test]
    fn an_animatable_extend_declaration_is_rewritten() {
        let src =
            "@AnimatableExtend(Text)\nfunction animWidth(width: number) {\n  .width(width)\n}\n";
        let masked = mask_builder_decorators_with_locals(src);
        assert!(
            !masked.source.contains("@AnimatableExtend"),
            "{}",
            masked.source
        );
        assert!(
            masked.source.contains(
                "function animWidth(width: number, elmtId, isInitialRender, parent): void {"
            ),
            "{}",
            masked.source
        );
        assert!(
            masked.source.contains(
                "Text.createAnimatableProperty(\"animWidth\", width, (width: number) => {"
            ),
            "{}",
            masked.source
        );
        assert!(
            masked
                .source
                .contains("ViewStackProcessor.StartGetAccessRecordingFor(elmtId);"),
            "{}",
            masked.source
        );
        assert!(
            masked
                .source
                .contains("ViewStackProcessor.GetAndPushFrameNode(\"Text\", elmtId);"),
            "{}",
            masked.source
        );
        assert!(
            masked.source.contains("Text.width(width);"),
            "{}",
            masked.source
        );
        assert!(
            masked.source.contains("parent.finishUpdateFunc(elmtId);"),
            "{}",
            masked.source
        );
        assert!(
            masked
                .source
                .contains("Text.updateAnimatableProperty(\"animWidth\", width);"),
            "{}",
            masked.source
        );
        // The declaration is emitted as text, so it must not also enter the `@Extend` table.
        assert!(masked.extends.is_empty(), "{}", masked.source);
        assert_eq!(
            masked.animatable_extends,
            vec![("Text".to_string(), "animWidth".to_string())],
            "{}",
            masked.source
        );
    }

    /// Both growing shapes keep the source's length in the parser view, and only the lowering's
    /// view grows.
    ///
    /// `@AnimatableExtend(Text)` puts the 561-byte function `processAnimatableExtend` builds where
    /// 74 bytes of declaration stood; `@Concurrent` inserts the 22-byte `"use concurrent"`
    /// directive. A reader that takes an offset from a parser over a grown view and slices
    /// `source` with it reads past the end once the growth outweighs what is left of the file
    /// (`end byte index 568 out of bounds for string of length 107`), and the tables are the same
    /// either way, so nothing is lost by giving that reader the shorter shape.
    #[test]
    fn a_growing_rewrite_keeps_the_parser_views_length() {
        let animatable =
            "@AnimatableExtend(Text)\nfunction animWidth(width: number) {\n  .width(width)\n}\n";
        let concurrent = "@Concurrent\nfunction work(): number {\n  return 1;\n}\n";
        for src in [animatable, concurrent] {
            let parser_view = mask_builder_decorators(src);
            assert_eq!(
                parser_view.source.len(),
                src.len(),
                "the parser view keeps the length: {}",
                parser_view.source
            );
            assert_eq!(
                parser_view.source.matches('\n').count(),
                src.matches('\n').count(),
                "and the line breaks: {}",
                parser_view.source
            );
            assert!(
                !parser_view.source.contains("@AnimatableExtend")
                    && !parser_view.source.contains("@Concurrent"),
                "the decorator still leaves the parser view: {}",
                parser_view.source
            );
            let lowering_view = mask_builder_decorators_with_locals(src);
            assert!(
                lowering_view.source.len() > src.len(),
                "the lowering writes the generated text: {}",
                lowering_view.source
            );
            // The two views differ in their text only; what the emitters read is the same.
            assert_eq!(parser_view.builders, lowering_view.builders);
            assert_eq!(parser_view.locals, lowering_view.locals);
            assert_eq!(parser_view.styles.len(), lowering_view.styles.len());
            assert_eq!(parser_view.extends.len(), lowering_view.extends.len());
            assert_eq!(
                parser_view.animatable_extends,
                lowering_view.animatable_extends
            );
        }
    }

    /// A file whose struct name sits inside the bytes a growing rewrite adds: the checker reads
    /// offsets off its parser view and cuts `source` with them (`struct_heritage_violations` and
    /// `struct_object_field_types` both write `source[..id.span.start]`), which is the slice that
    /// panicked once the view grew. With the view at the source's own length the offset is the
    /// source's, and every position the checker reports cuts the source on a character boundary.
    #[test]
    fn the_checker_reports_positions_the_source_can_be_cut_at() {
        let sources = [
            // `struct S` sits 5 bytes from the end; the `@Concurrent` directive is 22 bytes, so
            // the offset taken from the grown view is past the end of the source.
            "@Concurrent\nfunction work(): number {\n  return 1;\n}\n@Component\nstruct S {}\n",
            // The generated `@AnimatableExtend` body is 508 bytes longer than the declaration.
            "@AnimatableExtend(Text)\nfunction animWidth(width: number) {\n  .width(width)\n}\n@Component\nstruct S {}\n",
        ];
        for source in sources {
            let name = source
                .find("struct S {")
                .expect("the source declares the struct");
            let grown = mask_builder_decorators_with_locals(source).source;
            let in_grown = grown.find("struct S {").expect("and so does its view");
            assert!(
                in_grown > source.len(),
                "the grown view puts the struct name past the end of the source: {in_grown} > {}",
                source.len()
            );
            let view = mask_builder_decorators(source).source;
            assert_eq!(
                view.find("struct S {"),
                Some(name),
                "the parser view keeps the source's offset"
            );
            // This test hands in source text only, so there are no import edges to read and the
            // declaration index is empty — the checker's answer is the one it gave before the
            // index existed, which is what the position assertions here are about.
            let program = crate::build::stage::program::ProgramModel::default();
            let model = crate::build::stage::program::FileModel::for_source(&program, None, source);
            for diagnostic in crate::build::stage::ets_checker::check_with_declarations(
                "ets/pages/Index.ets",
                source,
                &model,
            ) {
                let line = source
                    .split('\n')
                    .nth(diagnostic.line.saturating_sub(1))
                    .unwrap_or_else(|| {
                        panic!(
                            "{}:{} is past the end of the source",
                            diagnostic.line, diagnostic.column
                        )
                    });
                assert!(
                    diagnostic.column <= line.chars().count() + 1,
                    "{}:{} ({}) is past the end of the line {line:?}",
                    diagnostic.line,
                    diagnostic.column,
                    diagnostic.message
                );
                let before: usize = source
                    .split('\n')
                    .take(diagnostic.line.saturating_sub(1))
                    .map(|line| line.len() + 1)
                    .sum();
                let offset = before
                    + line
                        .char_indices()
                        .nth(diagnostic.column.saturating_sub(1))
                        .map_or(line.len(), |(at, _)| at);
                assert!(
                    offset <= source.len() && source.is_char_boundary(offset),
                    "{}:{} ({}) does not cut the source: {offset} of {} bytes",
                    diagnostic.line,
                    diagnostic.column,
                    diagnostic.message,
                    source.len()
                );
            }
        }
    }

    /// A top-level `@Builder` function is blanked and its name recorded.
    #[test]
    fn a_builder_function_is_blanked_and_named() {
        let src = "@Builder\nfunction badge() {\n  Text('x')\n}\nlet y = 2;\n";
        let masked = mask_builder_decorators(src);
        assert_eq!(masked.builders, vec!["badge".to_string()]);
        assert!(!masked.source.contains("@Builder"), "{}", masked.source);
        assert!(masked.source.contains("let y = 2;"), "{}", masked.source);
    }

    /// A `@Builder` struct method loses its decorator but keeps its body, and its name becomes
    /// a local builder name.
    #[test]
    fn a_builder_method_keeps_its_body() {
        let src = "class Card {\n  @Builder\n  badge(t: string) {\n    Text(t)\n  }\n}\n";
        let masked = mask_builder_decorators(src);
        assert_eq!(masked.locals, vec!["badge".to_string()]);
        assert!(masked.source.contains("Text(t)"), "{}", masked.source);
        assert!(
            masked.source.contains("@Builder"),
            "a member decorator stays for the member reader: {}",
            masked.source
        );
    }

    /// `@Concurrent` on a top-level function is blanked and the body gains the directive
    /// `processConcurrent` prepends; the declaration itself stays whole.
    #[test]
    fn a_concurrent_function_keeps_its_declaration() {
        let src = "@Concurrent\nfunction parseYAMLInBackground(content: string): boolean {\n  return true;\n}\nconst after = 1;\n";
        let masked = mask_builder_decorators_with_locals(src);
        assert!(!masked.source.contains("@Concurrent"), "{}", masked.source);
        assert!(
            masked
                .source
                .contains("function parseYAMLInBackground(content: string): boolean {"),
            "{}",
            masked.source
        );
        assert!(
            masked.source.contains("\"use concurrent\";"),
            "{}",
            masked.source
        );
        assert!(
            masked.source.contains("const after = 1;"),
            "{}",
            masked.source
        );
    }

    /// The same decorator on a struct/class method is blanked, and the method keeps its name
    /// and body: blanking stops at the decorator's own end.
    #[test]
    fn a_concurrent_method_keeps_its_name() {
        let src = "class Worker {\n  @Concurrent\n  run(task: number) {\n    return task;\n  }\n  other() {}\n}\n";
        let masked = mask_builder_decorators(src);
        assert!(!masked.source.contains("@Concurrent"), "{}", masked.source);
        assert!(
            masked.source.contains("run(task: number)"),
            "{}",
            masked.source
        );
        assert!(masked.source.contains("other() {}"), "{}", masked.source);
        assert_eq!(masked.source.len(), src.len(), "the mask keeps the length");
    }

    /// The same decorator on an arrow-function variable is blanked and the initializer stays.
    #[test]
    fn a_concurrent_arrow_variable_keeps_its_initializer() {
        let src = "@Concurrent\nconst heavy = (n: number): number => {\n  return n * 2;\n};\n";
        let masked = mask_builder_decorators(src);
        assert!(!masked.source.contains("@Concurrent"), "{}", masked.source);
        assert!(
            masked
                .source
                .contains("const heavy = (n: number): number => {"),
            "{}",
            masked.source
        );
        assert_eq!(masked.source.len(), src.len(), "the mask keeps the length");
    }

    /// The decorator's argument list, when a source writes one, is blanked with it.
    #[test]
    fn a_concurrent_decorator_with_arguments_is_blanked_as_a_whole() {
        let src = "@Concurrent()\nfunction work() {}\n";
        let masked = mask_builder_decorators_with_locals(src);
        assert!(!masked.source.contains("@Concurrent"), "{}", masked.source);
        assert!(
            masked.source.contains("function work() {"),
            "{}",
            masked.source
        );
        assert!(
            masked.source.contains("\"use concurrent\";"),
            "{}",
            masked.source
        );
    }

    /// The modifiers between the decorator and `function` do not hide the declaration: an
    /// `export`ed `@Concurrent` function still takes the directive.
    #[test]
    fn a_concurrent_exported_function_keeps_its_modifier_and_takes_the_directive() {
        let src = "@Concurrent\nexport function work() {\n  return 1;\n}\n";
        let masked = mask_builder_decorators_with_locals(src);
        assert!(
            masked.source.contains("export function work() {"),
            "{}",
            masked.source
        );
        assert!(
            masked.source.contains("\"use concurrent\";"),
            "{}",
            masked.source
        );
    }

    /// `processAnimateToOrImmediately`: a bare call takes the `Context.` receiver.
    #[test]
    fn an_animate_to_call_takes_the_global_context() {
        let src = "function run() {\n  animateTo({ duration: 1 }, () => {});\n  animateToImmediately({ duration: 1 }, () => {});\n  this.animateTo({ duration: 1 }, () => {});\n}\n";
        let masked = mask_builder_decorators_with_locals(src);
        assert!(
            masked.source.contains("Context.animateTo({ duration: 1 }"),
            "{}",
            masked.source
        );
        assert!(
            masked
                .source
                .contains("Context.animateToImmediately({ duration: 1 }"),
            "{}",
            masked.source
        );
        assert!(
            masked.source.contains("this.animateTo({ duration: 1 }"),
            "a member call keeps its receiver: {}",
            masked.source
        );
    }

    /// `processWorker`: the script URL loses its `.ts` suffix; a bare `new Worker(…)` and a
    /// string that is not the script URL stay as written.
    #[test]
    fn a_worker_script_url_loses_its_type_suffix() {
        let src = "const a = new worker.Worker('entry/src/workers/task.ts');\nconst b = new Worker('entry/src/workers/task.ts');\nconst c = 'entry/src/workers/task.ts';\n";
        let masked = mask_builder_decorators_with_locals(src);
        assert!(
            masked
                .source
                .contains("new worker.Worker('entry/src/workers/task.js')"),
            "{}",
            masked.source
        );
        assert!(
            masked
                .source
                .contains("new Worker('entry/src/workers/task.ts')"),
            "only a namespaced construction is rewritten: {}",
            masked.source
        );
        assert!(
            masked
                .source
                .contains("const c = 'entry/src/workers/task.ts';"),
            "{}",
            masked.source
        );
    }
}

// ── builder helper emission ──────────────────────────────────────────────────────────
// Emitting the declarations a `build()` body can call.
//
// Three kinds share one table because they are all callable from a build body:
//
// * `@Extend(Comp)` becomes a free function `__<Comp>__<name>(…)` whose body writes the
// attributes onto the current component;
// * `@Styles` emits nothing at all: every call site is inlined with that site's component;
// * `@Builder` becomes a function whose body is the same view protocol `build()` uses.

#[cfg(test)]
mod builder_tests {
    use super::*;

    /// An `@Extend` helper writes its chain onto the component it extends.
    #[test]
    fn an_extend_helper_writes_its_chain() {
        let out = emit_extend(&ExtendFn {
            name: "mono".to_string(),
            comp: "Text".to_string(),
            params_text: "size: number".to_string(),
            body: vec![("fontFamily".to_string(), vec!["'mono'".to_string()])],
            order: 0,
            source_order: 0,
        });
        assert!(
            out.contains("function __Text__mono(size: number): void {"),
            "{out}"
        );
        assert!(out.contains("Text.fontFamily('mono');"), "{out}");
    }

    /// A `@Builder` function emits the view protocol, with the parent passed in last.
    #[test]
    fn a_builder_function_emits_the_view_protocol() {
        let out = emit_builder(
            &Builder {
                name: "badge".to_string(),
                params: vec!["t: string".to_string()],
                body: "Text(t)".to_string(),
                is_export: false,
                order: 0,
                comment: Vec::new(),
            },
            &[],
            &[],
            &[],
        )
        .expect("emit");
        assert!(
            out.contains("function badge(t: string, parent = null) {"),
            "{out}"
        );
        assert!(out.contains("Text.create(t);"), "{out}");
    }

    /// An optional parameter keeps its written type but is still captured by name.
    #[test]
    fn an_optional_builder_parameter_is_captured_by_its_name() {
        let out = emit_builder(
            &Builder {
                name: "tag".to_string(),
                params: vec!["text?: string".to_string()],
                body: "Text(text)".to_string(),
                is_export: false,
                order: 0,
                comment: Vec::new(),
            },
            &[],
            &[],
            &[],
        )
        .expect("emit");
        assert!(
            out.contains("function tag(text?: string, parent = null) {"),
            "{out}"
        );
        assert!(out.contains("const __text__ = text;"), "{out}");
        assert!(
            out.contains("(elmtId, isInitialRender, text = __text__) =>"),
            "{out}"
        );
    }
}

/// The arrow function a `CustomDialogController`'s `builder:` field receives.
///
/// `createCustomComponentBuilderArrowFunction` (`process_ui_syntax.js:254`) emits exactly five
/// statements, in this order, and they are the body below:
///
/// ```text
/// () => {
///   let jsDialog = new <Cmp>(…);                  // JS_DIALOG + createCustomComponentNewExpression
///   jsDialog.setController(<owner>);              // SET_CONTROLLER_METHOD
///   <ViewPU>.create(jsDialog);                    // createViewCreate
///   let paramsLambda = () => { … };               // assignComponentParams
///   jsDialog.paramsGenerator_ = paramsLambda;     // assignmentFunction
/// }
/// ```
///
/// `createViewCreate` (`process_component_member.js:477`) names
/// `BASE_COMPONENT_NAME_PU` (`ViewPU`) whenever `partialUpdateMode` is on, whatever protocol the
/// dialog's own struct lowers to: the arrow is built by the *call site*, not by the dialog
/// class, so a `@ComponentV2` dialog is still handed to `ViewPU.create`.
///
/// The owner (`this.<field>`) is the controller's own field, which is the property the
/// controller construction is assigned to; ``owner`` carries it.
/// The controller expression `setController(…)` is handed: the field the construction is
/// stored in, and the comment block that field keeps between `this.` and its name.
pub(crate) struct ControllerOwner<'a> {
    pub(crate) name: &'a str,
    pub(crate) comments: &'a [String],
}

pub(crate) fn custom_dialog_builder(
    component: &str,
    params: &str,
    controller: ControllerOwner<'_>,
    page: &str,
    line: usize,
    column: usize,
    indent: &str,
) -> String {
    let body = format!("{indent}    ");
    let inner = format!("{body}    ");
    // A plain controller member keeps its comment block between `this.` and the name: the
    // reference's printer emits the field's leading trivia where it appends the owner
    // (measured: `fixtures/comment-leading`, `MEMBER_PLAIN`; `fixtures/configuration-page`,
    // `/* 自定义弹框 */` + `// 配置是否保存弹框 Controller定义`).
    let mut owner = String::from("this.");
    for comment in controller.comments {
        owner.push_str(&format!("\n{body}{comment}"));
    }
    if !controller.comments.is_empty() {
        owner.push_str(&format!("\n{body}"));
    }
    owner.push_str(controller.name);
    format!(
        "() => {{\n\
         {body}let {js_dialog} = new {component}(this, {params}, {undefined}, -1, () => {{ }}, {{ page: \"{page}\", line: {line}, col: {column} }});\n\
         {body}{js_dialog}.{set_controller}({owner});\n\
         {body}{view}.{create}({js_dialog});\n\
         {body}let {params_lambda} = () => {{\n\
         {inner}return {params};\n\
         {body}}};\n\
         {body}{js_dialog}.{params_generator} = {params_lambda};\n\
         {indent}}}",
        js_dialog = pre_define::JS_DIALOG,
        undefined = pre_define::COMPONENT_CONSTRUCTOR_UNDEFINED,
        set_controller = pre_define::SET_CONTROLLER_METHOD,
        view = pre_define::BASE_COMPONENT_NAME_PU,
        create = pre_define::COMPONENT_CREATE_FUNCTION,
        params_lambda = pre_define::COMPONENT_PARAMS_LAMBDA_FUNCTION,
        params_generator = pre_define::COMPONENT_PARAMS_FUNCTION,
    )
}

/// The same arrow as AIM: the construction `judgment 4` moved into the pass, so the pass stops
/// reading [`custom_dialog_builder`]'s text back through the front end
/// (`aim::pass::assembly::lowered_generated_expression`).
///
/// Every statement and every argument is the node the text arm writes: `new <Cmp>(this, params,
/// undefined, -1, () => {}, { page, line, col })`, `setController(this.<owner>)`,
/// `ViewPU.create(jsDialog)`, the `paramsLambda` arrow, and its `paramsGenerator_` assignment.
/// The owner's comment block is the printer's trivia and has no AIM slot, so it stays with the
/// text arm — a byte-level difference the gate measures as none (comments are not code).
#[allow(dead_code)] // ⑦-U 过渡：R7C 接生产前只由等价门禁调用（ROWAN-R7C.md 登记）
pub(crate) fn custom_dialog_builder_aim(
    component: &str,
    params: aim::Expression,
    controller: ControllerOwner<'_>,
    page: &str,
    line: usize,
    column: usize,
) -> aim::Expression {
    let span = aim_span();
    let js_dialog = pre_define::JS_DIALOG;
    let construction = aim::Expression::New(aim::NewExpression {
        callee: Box::new(aim_ident(component)),
        arguments: vec![
            aim_this(),
            params.clone(),
            aim_ident(pre_define::COMPONENT_CONSTRUCTOR_UNDEFINED),
            // `-1` is the unary the reference's own text parses to, not a negative literal.
            aim::Expression::Unary(aim::UnaryExpression {
                operator: "-".to_string(),
                argument: Box::new(aim_numeric("1")),
                span,
            }),
            aim::Expression::Arrow(aim::ArrowFunctionExpression {
                params: Vec::new(),
                return_type_facts: aim::TypeFacts::none(),
                body: aim::ArrowBody::Block(aim_block(Vec::new())),
                is_async: false,
                span,
            }),
            aim::Expression::Object(aim::ObjectExpression {
                properties: vec![
                    aim_object_property("page", aim_string(page)),
                    aim_object_property("line", aim_numeric(&line.to_string())),
                    aim_object_property("col", aim_numeric(&column.to_string())),
                ],
                span,
            }),
        ],
        span,
    });
    let declare_dialog = aim_variable_let(js_dialog, Some(construction), span);
    let set_controller = aim_expr(aim_call(
        aim_member(aim_ident(js_dialog), pre_define::SET_CONTROLLER_METHOD),
        vec![aim_member(aim_this(), controller.name)],
    ));
    let create_view = aim_expr(aim_call(
        aim_member(
            aim_ident(pre_define::BASE_COMPONENT_NAME_PU),
            pre_define::COMPONENT_CREATE_FUNCTION,
        ),
        vec![aim_ident(js_dialog)],
    ));
    let params_lambda = pre_define::COMPONENT_PARAMS_LAMBDA_FUNCTION;
    let declare_lambda = aim_variable_let(
        params_lambda,
        Some(aim::Expression::Arrow(aim::ArrowFunctionExpression {
            params: Vec::new(),
            return_type_facts: aim::TypeFacts::none(),
            body: aim::ArrowBody::Block(aim_block(vec![aim::Statement::Return(
                aim::ReturnStatement {
                    argument: Some(params),
                    span,
                },
            )])),
            is_async: false,
            span,
        })),
        span,
    );
    let assign_generator = aim_assign(
        aim_member(aim_ident(js_dialog), pre_define::COMPONENT_PARAMS_FUNCTION),
        aim_ident(params_lambda),
    );
    aim::Expression::Arrow(aim::ArrowFunctionExpression {
        params: Vec::new(),
        return_type_facts: aim::TypeFacts::none(),
        body: aim::ArrowBody::Block(aim_block(vec![
            declare_dialog,
            set_controller,
            create_view,
            declare_lambda,
            assign_generator,
        ])),
        is_async: false,
        span,
    })
}

/// `let <name> = <init>;` — the two locals the dialog arrow declares.
#[allow(dead_code)] // ⑦-U 过渡：R7C 接生产前只由等价门禁调用（ROWAN-R7C.md 登记）
fn aim_variable_let(
    name: &str,
    init: Option<aim::Expression>,
    span: aim::AimSpan,
) -> aim::Statement {
    aim::Statement::Declaration(aim::Declaration::Variable(aim::VariableDeclaration {
        kind: aim::VariableKind::Let,
        declarations: vec![aim::VariableDeclarator {
            binding: aim::BindingPattern::Identifier(name.to_string()),
            type_facts: aim::TypeFacts::none(),
            init,
            definite: false,
            span,
        }],
        is_declare: false,
        span,
    }))
}

/// One `key: value` of the arrow's `{ page, line, col }` argument.
#[allow(dead_code)] // ⑦-U 过渡：R7C 接生产前只由等价门禁调用（ROWAN-R7C.md 登记）
fn aim_object_property(key: &str, value: aim::Expression) -> aim::ObjectProperty {
    aim::ObjectProperty {
        kind: aim::PropertyKind::Init,
        key: Some(key.to_string()),
        computed: false,
        value: Some(value),
        method: false,
        shorthand: false,
        span: aim_span(),
    }
}

// `createNavigationInit` (`process_ui_syntax.js`) registers the global `@Builder` functions a
// project's `routerMap` names. The map is per module and the lowering runs per file, so the
// pipeline publishes it here and each file looks itself up.

/// One `NavigationBuilderRegister` argument pair, by the name the router map gave it.
#[derive(Clone, Debug)]
pub(crate) struct RouterEntry {
    pub(crate) name: String,
    pub(crate) build_function: String,
}

static ROUTER_MAP: std::sync::OnceLock<
    std::sync::RwLock<std::collections::BTreeMap<String, Vec<RouterEntry>>>,
> = std::sync::OnceLock::new();

fn router_map() -> &'static std::sync::RwLock<std::collections::BTreeMap<String, Vec<RouterEntry>>>
{
    ROUTER_MAP.get_or_init(|| std::sync::RwLock::new(std::collections::BTreeMap::new()))
}

/// Publish one module's `routerMap`, keyed by `<module>/src/main/ets/<page>.ets`.
pub(crate) fn set_router_map(entries: &[crate::build::deps::pipeline::RouterMapEntry]) {
    let Ok(mut map) = router_map().write() else {
        return;
    };
    for entry in entries {
        let slot = map.entry(entry.page_source_file.clone()).or_default();
        if !slot.iter().any(|existing| {
            existing.name == entry.name && existing.build_function == entry.build_function
        }) {
            slot.push(RouterEntry {
                name: entry.name.clone(),
                build_function: entry.build_function.clone(),
            });
        }
    }
}

/// The `NavigationBuilderRegister` block a file's end carries, or `None` when it has nothing
/// to register.
///
/// The reference registers only the pairs whose `buildFunction` is a global `@Builder`
/// function (`GLOBAL_CUSTOM_BUILDER_METHOD`), and writes them into one IIFE per file, after
/// every declaration the file emits.
pub(crate) fn navigation_init(page: &str, declared: &[&str]) -> Option<String> {
    let map = router_map().read().ok()?;
    let entries = map.get(page)?;
    let calls: Vec<String> = entries
        .iter()
        .filter(|entry| declared.contains(&entry.build_function.as_str()))
        .map(|entry| {
            format!(
                "        NavigationBuilderRegister(\"{}\", wrapBuilder({}));",
                entry.name, entry.build_function
            )
        })
        .collect();
    if calls.is_empty() {
        return None;
    }
    Some(format!(
        "(function () {{\n    if (typeof NavigationBuilderRegister === \"function\") {{\n{}\n    }}\n}})();",
        calls.join("\n")
    ))
}

// ---------------------------------------------------------------------------
// The diagnostics `process_ui_syntax.js` raises.
//
// The shipped bundle is one line; the byte offsets cited below are the positions of the
// `code:"109xxxxx"` literals in
// `<sdk>/default/openharmony/ets/build-tools/ets-loader/lib/process_ui_syntax.js`.
//
// The reference keeps one array per file (`transformLog.errors`, emptied by `resetLog`) and
// `getTransformLog` resolves each entry's `pos` into a line and a column; an entry pushed with
// **no** `pos` comes out with `line`/`column` undefined, i.e. as a file-level message.
// `stage/utils.rs` records why the tree has a single `Diagnostic` shape; this module keeps that
// shape for the same reason — accumulate per file, split by severity, print with a code and a
// position. Nothing here prints and nothing here keeps per-build state: every predicate reads
// the file's text plus the switches the reference reads off `projectConfig` /
// `partialUpdateConfig` / the resource config.
//
// | code | where in the reference | judge |
// |---|---|---|
// | `10904336` | `createNavigationInit` @15254, code @15696 | `unregistered_router_build_functions` |
// | `10905109` | main visitor `f(e)` @6364, code @12222 | `diagnostics` |
// | `10905215` | `validatorCard` @62445, code @63054 | `card_decorator_violations` |
// | `10905216` | `validatorCard` @62445, code @62952 | `card_component_violations` |
// | `10905335` | `validateCustomDialogControllerBuilderInit` @19949, code @20137 | `custom_dialog_builder_violations` |
// | `10906217` | `createPreviewElseBlock` @61288, code @61622 | `entry_object_parameter_violations` |
// | `10906218` | `createEntryFunction` @44464, code @45101 | `entry_object_parameter_violations` |
// | `10906334` | `getResourceDataNode` @23843, code @24417 | `unsupported_resource_type_violations` |
// | `10906401` | `resourcePreviewMessage` @23688, code @23829 | `accelerate_preview_violation` |
//
// `10905214` (`Card page cannot use import.`, `validatorCard`'s `CARD_LOG_TYPE_IMPORT` case,
// `CARD_LOG_TYPE_IMPORT` being `3` in `pre_define.js`) is deliberately **not** implemented: it
// has a producer and no caller. The whole loader tree calls `validatorCard` twice — once from
// `process_component_build.js:1 @10745` with `CARD_LOG_TYPE_COMPONENTS` and once from
// `validate_ui_syntax.js`'s `validateStateVariable` with `CARD_LOG_TYPE_DECORATORS` — and
// `CARD_LOG_TYPE_IMPORT` occurs only in `pre_define.js`'s own definition and in that single
// `switch` case. No build reaches it, so implementing a trigger here would invent a path the
// reference does not have; the test `a_card_page_import_reports_nothing` locks that reading.
//
// Which of these codes a build can reach depends on the switches it can supply:
//
// | code | switch | hvolt |
// |---|---|---|
// | `10905215` `10905216` `10906218` | `card` — `projectConfig.cardObj[resourceFileName]` | source: the module's `[[module.forms]]` (`form_config.json` `forms[]`), published by `ets_assemble::publish_card_pages` |
// | `10906217` | `preview` — `projectConfig.isPreview` | no input: hvolt has no preview build mode |
// | `10906401` | `accelerate_preview` | no input: the IDE's accelerate-preview pipe is the only producer |
//
// `ProjectSwitches::for_file` is that resolution for one file; `ProjectSwitches::default` is the
// build-shaped default a switch-less caller (and every unit test) uses.
//
// Where the findings go: `diagnostics` is a pure function of `(source, builders, switches)` and
// `unregistered_router_build_functions` reads the same `routerMap` `navigation_init` reads, so
// this stage can be wired in without touching either of them. The per-file hook itself is the
// build's console path (`ets_assemble::check_types` has that shape) and is not part of this
// change, which is why the module carries `allow(dead_code)`.
#[allow(dead_code)] // the per-file hook is the build's console path, not this stage's
pub(crate) mod diagnostics {
    use crate::build::compile::ets_source_map::{line_column, SourcePosition};
    use crate::build::lex::{matching_delimiter, split_top_level_commas, tokenize, Kind, Token};
    use std::collections::BTreeSet;

    /// `CARD_ENABLE_COMPONENTS` (`pre_define.js`): the components a card page may not
    /// instantiate. `validatorCard` receives it as `CARD_LOG_TYPE_COMPONENTS` (`2`).
    const CARD_COMPONENTS: [&str; 7] = [
        "AbilityComponent",
        "PluginComponent",
        "FormComponent",
        "RemoteWindow",
        "XComponent",
        "Web",
        "RichText",
    ];

    /// `CARD_ENABLE_DECORATORS` (`pre_define.js`): the decorators a card page may not put on a
    /// state variable. `validatorCard` receives it as `CARD_LOG_TYPE_DECORATORS` (`1`).
    const CARD_DECORATORS: [&str; 4] = [
        "@StorageLink",
        "@StorageProp",
        "@LocalStorageLink",
        "@LocalStorageProp",
    ];

    /// `RESOURCE_TYPE` (`pre_define.js`): the type segment a `$r(…)` name may carry. The
    /// reference's map is `{color:10001, …, symbol:40000}`; only the key set is judged here.
    const RESOURCE_TYPES: [&str; 12] = [
        "color", "float", "string", "plural", "boolean", "intarray", "integer", "pattern",
        "strarray", "media", "rawfile", "symbol",
    ];

    /// `RESOURCE` (`pre_define.js`).
    const RESOURCE: &str = "$r";
    /// `RESOURCE_RAWFILE` (`pre_define.js`).
    const RESOURCE_RAWFILE: &str = "$rawfile";
    /// `WRAPBUILDER_FUNCTION` (`pre_define.js`).
    const WRAPBUILDER_FUNCTION: &str = "wrapBuilder";
    /// `MUTABLEBUILDER_FUNCTION` (`pre_define.js`).
    const MUTABLEBUILDER_FUNCTION: &str = "mutableBuilder";
    /// `CUSTOM_DIALOG_CONTROLLER_BUILDER` (`pre_define.js`).
    const CARD_BUILDER_PROPERTY: &str = "builder";
    /// `SET_CONTROLLER_CTR_TYPE` (`pre_define.js`): the controller a `builder:` belongs to.
    const CUSTOM_DIALOG_CONTROLLER: &str = "CustomDialogController";
    /// `COMPONENT_DECORATOR_ENTRY` (`pre_define.js`).
    const ENTRY_DECORATOR: &str = "Entry";

    /// One finding, in the shape the console prints:
    /// `<severity> <code> <file>:<line>:<col> <message>`.
    pub(crate) struct UiSyntaxDiagnostic {
        pub(crate) severity: &'static str,
        pub(crate) code: &'static str,
        /// One-based, as `getLineAndCharacterOfPosition` returns. `None` where the reference
        /// pushes the entry without a `pos`, which `getTransformLog` turns into an undefined
        /// line and column — a file-level log (`10904336`, `10906401`).
        pub(crate) position: Option<SourcePosition>,
        pub(crate) message: String,
    }

    impl UiSyntaxDiagnostic {
        /// A finding anchored at a byte offset of the file being transformed.
        fn at(
            severity: &'static str,
            code: &'static str,
            source: &str,
            offset: usize,
            message: String,
        ) -> Self {
            Self {
                severity,
                code,
                position: Some(line_column(source, offset)),
                message,
            }
        }

        /// A finding the reference logs against the whole file, with no position.
        pub(crate) fn file_level(
            severity: &'static str,
            code: &'static str,
            message: String,
        ) -> Self {
            Self {
                severity,
                code,
                position: None,
                message,
            }
        }

        /// The canonical one-line form `scripts/oracle/diagnostics.py` compares; a file-level
        /// finding prints `-` for both the line and the column.
        pub(crate) fn line(&self, file: &str) -> String {
            match self.position {
                Some(position) => format!(
                    "{} {} {file}:{}:{} {}",
                    self.severity, self.code, position.line, position.column, self.message
                ),
                None => format!(
                    "{} {} {file}:-:- {}",
                    self.severity, self.code, self.message
                ),
            }
        }
    }

    /// The `projectConfig` switches the judgements read, resolved by the caller exactly where the
    /// reference resolves them (`_main.projectConfig`, `_main.partialUpdateConfig`).
    ///
    /// `partial_update` defaults to `true`: hvolt lowers every file in partial-update mode, and
    /// the reference gates both `@Entry`-in-card codes on it.
    ///
    /// Of the other three only `card` has an input in hvolt's project files; `preview` and
    /// `accelerate_preview` are build modes nothing in this tree can set, so the two codes they
    /// gate (`10906217`, `10906401`) stay unreachable. `Default` keeps every switch at its
    /// build-shaped default and never reads the published card table, so a test's expectations
    /// do not depend on what a previous build published; `for_file` is the resolver the per-file
    /// hook uses.
    pub(crate) struct ProjectSwitches<'a> {
        /// `projectConfig.cardObj[resourceFileName]` — this file is a card page.
        ///
        /// Resolved from the module's widget definitions (`[[module.forms]]`, the `forms[]` of
        /// the `form_config.json` a `module.json5` metadata resource names), which
        /// `crate::build::ets_assemble::publish_card_pages` publishes per module; see
        /// [`ProjectSwitches::for_file`].
        pub(crate) card: bool,
        /// `projectConfig.isPreview` with a non-empty `componentCollection.previewComponent`.
        ///
        /// **No input.** `main.js::initProjectConfig` computes
        /// `projectConfig.isPreview || process.env.isPreview === "true"`, i.e. hvigor's preview
        /// *build mode*; hvolt builds one debug HAP and has no preview mode (the same reading
        /// `stage::validate_rules::preview_count` records). Supporting it would take a
        /// `--preview`-shaped build option that also fed `process_debug`'s debug-line branch,
        /// plus the `@Preview`-decorated struct list this tree does not collect.
        pub(crate) preview: bool,
        /// `partialUpdateConfig.partialUpdateMode`.
        pub(crate) partial_update: bool,
        /// The resource config's `isAcceleratePreview`.
        ///
        /// **No input.** Nothing reads it off a project file: the only producer is the IDE's
        /// accelerate-preview pipe (`ets-loader/server/build_pipe_server.js` — one component
        /// request with `supplement = {isAcceleratePreview: true, line, column, fileName}`, then
        /// `processResourceData(node, "", {isAcceleratePreview: true, log})`), while a batch
        /// build only sees `processComponentBlock`'s `{isAcceleratePreview: !1}` default.
        /// Supporting it means implementing that pipe, not reading another field.
        pub(crate) accelerate_preview: bool,
        /// `_main.resources`, flattened to `source.type.name` keys (`app.string.title`).
        ///
        /// `None` when the caller has no resource index: the existence half of
        /// `preCheckResourceData` cannot be judged then, and `10906334` stays silent rather than
        /// reporting a type for a name that would raise `10903329`/`10903330`/`10903331` instead.
        pub(crate) resources: Option<&'a BTreeSet<String>>,
    }

    impl Default for ProjectSwitches<'_> {
        fn default() -> Self {
            Self {
                card: false,
                preview: false,
                partial_update: true,
                accelerate_preview: false,
                resources: None,
            }
        }
    }

    impl<'a> ProjectSwitches<'a> {
        /// The switches for one file: `card` resolved from the module's published widget
        /// definitions, the two preview switches left at the only value a hvolt build can have
        /// (`false` — see the field docs), and `partial_update` at its build default.
        ///
        /// This is what the per-file hook hands `diagnostics`: the reference gates
        /// `validatorCard` and `createEntryNode` on `projectConfig.cardObj[resourceFileName]`, so
        /// the judgement needs the file name, not just its text.
        pub(crate) fn for_file(file: &str) -> Self {
            Self {
                card: crate::build::ets_assemble::card_page(file).is_some(),
                ..Self::default()
            }
        }
    }

    /// Every finding this stage raises for one file, in source order.
    ///
    /// `builders` is `CUSTOM_BUILDER_METHOD`: the `@Builder` function names this file declares
    /// (`Masked::builders`). `10904336` is not here — it needs the module's `routerMap` rather
    /// than the file's text, and lives in `unregistered_router_build_functions`.
    pub(crate) fn diagnostics(
        source: &str,
        builders: &[String],
        switches: &ProjectSwitches<'_>,
    ) -> Vec<UiSyntaxDiagnostic> {
        let mut out = Vec::new();
        out.extend(wrap_builder_parameter_violations(source, builders));
        for offset in custom_dialog_builder_violations(source) {
            out.push(UiSyntaxDiagnostic::at(
                "ERROR",
                "10905335",
                source,
                offset,
                "The builder should be initialized with a @CustomDialog Component.".to_string(),
            ));
        }
        // The three card codes share one gate: `projectConfig.cardObj[resourceFileName]`.
        if switches.card {
            for (offset, name) in card_component_violations(source) {
                out.push(UiSyntaxDiagnostic::at(
                    "ERROR",
                    "10905216",
                    source,
                    offset,
                    format!("Card page cannot use the component {name}."),
                ));
            }
            for (offset, decorator) in card_decorator_violations(source) {
                out.push(UiSyntaxDiagnostic::at(
                    "ERROR",
                    "10905215",
                    source,
                    offset,
                    format!("Card page cannot use {decorator}"),
                ));
            }
            out.extend(entry_object_parameter_violations(source, switches));
        }
        out.extend(unsupported_resource_type_violations(source, switches));
        if let Some(diagnostic) = accelerate_preview_violation(source, switches) {
            out.push(diagnostic);
        }
        out.sort_by_key(|diagnostic| match diagnostic.position {
            Some(position) => (position.line, position.column, diagnostic.code),
            None => (usize::MAX, 0, diagnostic.code),
        });
        out
    }

    /// `10905109` — `wrapBuilder` / `mutableBuilder` must be given a `@Builder` function.
    ///
    /// Code `@12222`, in the main visitor `f(e)` (`@6364`). The guard is
    /// `isCallExpression && isIdentifier(expression) && name === WRAPBUILDER_FUNCTION` (or
    /// `MUTABLEBUILDER_FUNCTION`), then `arguments && arguments[0] && (!isIdentifier(arguments[0])
    /// || !CUSTOM_BUILDER_METHOD.has(arguments[0]))`. `pos` is `e.getStart()`, the callee's start,
    /// and the message names the callee — not the argument.
    fn wrap_builder_parameter_violations(
        source: &str,
        builders: &[String],
    ) -> Vec<UiSyntaxDiagnostic> {
        let tokens = code_tokens(source);
        let mut found = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            if token.kind != Kind::Ident {
                continue;
            }
            if token.text != WRAPBUILDER_FUNCTION && token.text != MUTABLEBUILDER_FUNCTION {
                continue;
            }
            let Some(open) = tokens.get(index + 1).filter(|next| next.is_punct('(')) else {
                continue;
            };
            let Some(close) = matching_delimiter(source, open.start) else {
                continue;
            };
            let Some(first) = first_argument(&source[open.end..close]) else {
                continue;
            };
            let argument = first.trim();
            if argument.is_empty() {
                continue;
            }
            // A name is accepted only when this file declares it as a `@Builder` function; any
            // other shape of argument — an arrow, a literal, a call — reports.
            let accepted = is_bare_identifier(argument)
                && builders.iter().any(|name| name.as_str() == argument);
            if accepted {
                continue;
            }
            found.push(UiSyntaxDiagnostic::at(
                "ERROR",
                "10905109",
                source,
                token.start,
                format!(
                    "The {0}'s parameter should be '@Builder' function.",
                    token.text
                ),
            ));
        }
        found
    }

    /// `10905335` — a `CustomDialogController`'s `builder:` carries no initializer.
    ///
    /// Code `@20137`; the judgement is `isCustomDialogControllerPropertyAssignment` (`@19525`),
    /// reached from `createCustomDialogController`, which only walks `new
    /// CustomDialogController({ … })` with exactly one object-literal argument. The property must
    /// be a `PropertyAssignment` (`ShorthandPropertyAssignment` is not one, so `builder,` never
    /// reports) named `builder` **and** have no initializer: with one, the name is looked up in
    /// `customDialogs` instead and this code is never emitted. `pos` is the property's own start.
    fn custom_dialog_builder_violations(source: &str) -> Vec<usize> {
        let tokens = code_tokens(source);
        let mut found = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            if token.kind != Kind::Ident || token.text != CUSTOM_DIALOG_CONTROLLER {
                continue;
            }
            // `isCustomDialogController` requires a `new` expression.
            let Some(new) = index.checked_sub(1).and_then(|at| tokens.get(at)) else {
                continue;
            };
            if new.kind != Kind::Ident || new.text != "new" {
                continue;
            }
            let Some(open) = tokens.get(index + 1).filter(|next| next.is_punct('(')) else {
                continue;
            };
            let Some(close) = matching_delimiter(source, open.start) else {
                continue;
            };
            let pieces = top_level_pieces(source, open.end, close);
            if pieces.len() != 1 {
                continue;
            }
            let (piece_start, piece_end) = pieces[0];
            let piece = &source[piece_start..piece_end];
            let object_open = piece_start + (piece.len() - piece.trim_start().len());
            if !source[object_open..].starts_with('{') {
                continue;
            }
            let Some(object_close) = matching_delimiter(source, object_open) else {
                continue;
            };
            for (start, end) in top_level_pieces(source, object_open + 1, object_close) {
                let property = &source[start..end];
                let Some((name, initializer)) = property_name_and_initializer(property) else {
                    continue;
                };
                if name != CARD_BUILDER_PROPERTY {
                    continue;
                }
                if initializer.trim().is_empty() {
                    // The property's own start, with the indentation before it dropped.
                    found.push(start + (property.len() - property.trim_start().len()));
                }
            }
        }
        found
    }

    /// `10905216` — a card page instantiates a component it may not use.
    ///
    /// Code `@62952` in `validatorCard` (`@62445`), fed by `process_component_build.js:1 @10745`:
    /// the statement is an `ExpressionStatement` whose name is in `CARD_ENABLE_COMPONENTS`; `pos`
    /// is `e.getStart()`, the component name, and the message interpolates that same name. The
    /// call is recognised by the parenthesis (or the child block) that follows the name.
    fn card_component_violations(source: &str) -> Vec<(usize, String)> {
        let tokens = code_tokens(source);
        let mut found = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            if token.kind != Kind::Ident || !CARD_COMPONENTS.contains(&token.text) {
                continue;
            }
            let Some(next) = tokens.get(index + 1) else {
                continue;
            };
            if !next.is_punct('(') && !next.is_punct('{') {
                continue;
            }
            found.push((token.start, token.text.to_string()));
        }
        found
    }

    /// `10905215` — a card page decorates a state variable with a storage decorator.
    ///
    /// Code `@63054` in `validatorCard`, fed by `validate_ui_syntax.js`'s `validateStateVariable`:
    /// the decorator's text with its argument list stripped (`replace(/\(.*\)$/,"").trim()`) has
    /// to be in `CARD_ENABLE_DECORATORS`; `pos` is the decorator's `getStart()` (the `@`) and the
    /// message is `"Card page cannot use " + text` — **no trailing period**.
    fn card_decorator_violations(source: &str) -> Vec<(usize, String)> {
        let tokens = code_tokens(source);
        let mut found = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            if !token.is_punct('@') {
                continue;
            }
            let Some(name) = tokens.get(index + 1) else {
                continue;
            };
            if name.kind != Kind::Ident {
                continue;
            }
            let decorator = format!("@{}", name.text);
            if !CARD_DECORATORS.contains(&decorator.as_str()) {
                continue;
            }
            found.push((token.start, decorator));
        }
        found
    }

    /// `10906217` / `10906218` — `@Entry({…})` on a card page.
    ///
    /// The two messages are byte-identical (`'@Entry' doesn't support {} parameter in card`); only
    /// the branch that reached `createEntryNode` (`@44137`) differs:
    ///
    /// * preview (`0 !== previewComponent.length && projectConfig.isPreview`) →
    ///   `createPreviewComponentFunction` → `createPreviewElseBlock` (`@61288`), code `@61622`;
    /// * the ordinary entry branch (`partialUpdateMode`) → `createEntryFunction` (`@44464`),
    ///   code `@45101`.
    ///
    /// Both anchor at `componentCollection.entryComponentPos` — the `@Entry` decorator's own
    /// start, not the object literal — and both need `addStorageParam()`'s second value
    /// (`localStorageNode`, which is `@Entry`'s first argument when it is an object literal) to be
    /// an object literal.
    fn entry_object_parameter_violations(
        source: &str,
        switches: &ProjectSwitches<'_>,
    ) -> Vec<UiSyntaxDiagnostic> {
        if !switches.partial_update {
            return Vec::new();
        }
        // `createPreviewElseBlock` is the preview branch, `createEntryFunction` the other one.
        let code = if switches.preview {
            "10906217"
        } else {
            "10906218"
        };
        let tokens = code_tokens(source);
        let mut found = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            if !token.is_punct('@') {
                continue;
            }
            let Some(name) = tokens.get(index + 1) else {
                continue;
            };
            if name.kind != Kind::Ident || name.text != ENTRY_DECORATOR {
                continue;
            }
            let Some(open) = tokens.get(index + 2).filter(|next| next.is_punct('(')) else {
                continue;
            };
            let Some(close) = matching_delimiter(source, open.start) else {
                continue;
            };
            let Some(first) = first_argument(&source[open.end..close]) else {
                continue;
            };
            if !first.trim().starts_with('{') {
                continue;
            }
            found.push(UiSyntaxDiagnostic::at(
                "ERROR",
                code,
                source,
                token.start,
                "'@Entry' doesn't support {} parameter in card".to_string(),
            ));
        }
        found
    }

    /// `10906334` — a resource name whose type segment `$r(…)` does not support.
    ///
    /// Code `@24417` in `getResourceDataNode` (`@23843`), reached from `processResourceData`
    /// (`@22509`) only for `$r` — `$rawfile` takes the `isResourcefile` branch instead. Three
    /// conditions:
    ///
    /// * `preCheckResourceData` returned true: the name is three segments and `resourceCheck`
    ///   found it in `_main.resources` (a missing source / type / name is
    ///   `10903331` / `10903330` / `10903329` instead, so this code cannot be raised for a name
    ///   that does not exist);
    /// * `RESOURCE_TYPE[name[1]] === undefined`;
    /// * `!isAcceleratePreview` (that mode takes the other branch and reports `10906401`).
    ///
    /// The severity is the sixth argument, which `processResourceData` sets from
    /// `isNoSubstitutionTemplateLiteral(arguments[0])`: a backtick-quoted name with no
    /// substitution is a **WARN**, a quoted string an **ERROR**. `pos` is `t.getStart()` (`$r`).
    fn unsupported_resource_type_violations(
        source: &str,
        switches: &ProjectSwitches<'_>,
    ) -> Vec<UiSyntaxDiagnostic> {
        if switches.accelerate_preview {
            return Vec::new();
        }
        let Some(index) = switches.resources else {
            return Vec::new();
        };
        let tokens = code_tokens(source);
        let mut found = Vec::new();
        for (position, token) in tokens.iter().enumerate() {
            if token.kind != Kind::Ident || token.text != RESOURCE {
                continue;
            }
            let Some(open) = tokens.get(position + 1).filter(|next| next.is_punct('(')) else {
                continue;
            };
            let Some(close) = matching_delimiter(source, open.start) else {
                continue;
            };
            // `arguments[0].text` is only defined for a string or a template; any other argument
            // never reaches `getResourceDataNode`.
            let Some(argument) = tokens
                .iter()
                .find(|candidate| candidate.start >= open.end && candidate.end <= close)
            else {
                continue;
            };
            let Some((name, no_substitution)) = literal_name(argument) else {
                continue;
            };
            let segments: Vec<&str> = name.trim().split('.').collect();
            // `validateResourceData` judges the three-segment shape: `10905332` otherwise.
            if segments.len() != 3 || segments.iter().any(|segment| segment.is_empty()) {
                continue;
            }
            if !index.contains(name.trim()) {
                continue;
            }
            if RESOURCE_TYPES.contains(&segments[1]) {
                continue;
            }
            found.push(UiSyntaxDiagnostic::at(
                if no_substitution { "WARN" } else { "ERROR" },
                "10906334",
                source,
                token.start,
                format!("The resource type '{}' is not supported.", segments[1]),
            ));
        }
        found
    }

    /// `10906401` — `not support AcceleratePreview`, a file-level log.
    ///
    /// Code `@23829` in `resourcePreviewMessage` (`@23688`); the whole judgement is
    /// `e.isAcceleratePreview` on the resource-config object, and the entry carries **no `pos`**,
    /// so `getTransformLog` leaves the line and column undefined. `processResourceData` calls it
    /// on every path that refuses to evaluate a resource at compile time — a `$r` / `$rawfile`
    /// argument that is not a literal, and a `$rawfile` whose `isResourcefile` set
    /// `booleanValue`. The reference pushes one entry per hit; they are identical and file-level,
    /// so one is reported.
    fn accelerate_preview_violation(
        source: &str,
        switches: &ProjectSwitches<'_>,
    ) -> Option<UiSyntaxDiagnostic> {
        if !switches.accelerate_preview {
            return None;
        }
        let tokens = code_tokens(source);
        let takes_resource = tokens.iter().enumerate().any(|(position, token)| {
            if token.kind != Kind::Ident
                || (token.text != RESOURCE && token.text != RESOURCE_RAWFILE)
            {
                return false;
            }
            // `isResource` also demands `0 < e.arguments.length`.
            let Some(open) = tokens.get(position + 1).filter(|next| next.is_punct('(')) else {
                return false;
            };
            matching_delimiter(source, open.start)
                .is_some_and(|close| !source[open.end..close].trim().is_empty())
        });
        takes_resource.then(|| {
            UiSyntaxDiagnostic::file_level(
                "ERROR",
                "10906401",
                "not support AcceleratePreview".to_string(),
            )
        })
    }

    /// `10904336` — a `routerMap` entry names a `buildFunction` no global `@Builder` declares.
    ///
    /// Code `@15696` in `createNavigationInit` (`@15254`), called from the tail of
    /// `processUISyntax` (`@5829`). The reference walks `getStoredFileInfo().routerInfo` for the
    /// current file and keeps an entry only when `GLOBAL_CUSTOM_BUILDER_METHOD.has(entry.buildFunction)`;
    /// every other entry becomes a log record with **no `pos`**, i.e. a file-level message.
    /// `navigation_init` reads the same published map and silently drops those entries; this is
    /// the same derivation with them kept, one message per entry.
    pub(crate) fn unregistered_router_build_functions(
        page: &str,
        declared: &[&str],
    ) -> Vec<String> {
        let Ok(map) = super::router_map().read() else {
            return Vec::new();
        };
        let Some(entries) = map.get(page) else {
            return Vec::new();
        };
        entries
            .iter()
            .filter(|entry| !declared.contains(&entry.build_function.as_str()))
            .map(|entry| {
                format!(
                    "The buildFunction '{}' configured in the routerMap json file does not exist.",
                    entry.build_function
                )
            })
            .collect()
    }

    /// The tokens with comments dropped, so a neighbour in the stream is a neighbour in the code.
    fn code_tokens(source: &str) -> Vec<Token<'_>> {
        tokenize(source)
            .into_iter()
            .filter(|token| token.kind != Kind::Comment)
            .collect()
    }

    /// The first top-level comma-separated piece, untrimmed.
    fn first_argument(body: &str) -> Option<String> {
        split_top_level_commas(body).into_iter().next()
    }

    /// The absolute byte ranges of the top-level comma-separated pieces of `source[start..end]`.
    fn top_level_pieces(source: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
        let body = &source[start..end];
        let mut pieces = Vec::new();
        let mut depth = 0i32;
        let mut from = 0usize;
        for token in tokenize(body) {
            if token.kind != Kind::Punct {
                continue;
            }
            match token.text {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth -= 1,
                "," if depth == 0 => {
                    pieces.push((start + from, start + token.start));
                    from = token.end;
                }
                _ => {}
            }
        }
        if from < body.len() {
            pieces.push((start + from, start + body.len()));
        }
        pieces
    }

    /// `name: initializer` of one object-literal property, both untrimmed.
    ///
    /// `None` for anything that is not a `PropertyAssignment` with an identifier name: a shorthand
    /// (`builder,`), a method, or a computed name.
    fn property_name_and_initializer(body: &str) -> Option<(&str, &str)> {
        let mut depth = 0i32;
        for token in tokenize(body) {
            if token.kind != Kind::Punct {
                continue;
            }
            match token.text {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth -= 1,
                ":" if depth == 0 => {
                    let name = body[..token.start].trim();
                    if !is_bare_identifier(name) {
                        return None;
                    }
                    return Some((name, &body[token.end..]));
                }
                _ => {}
            }
        }
        None
    }

    /// Whether `text` is exactly one identifier.
    fn is_bare_identifier(text: &str) -> bool {
        let mut chars = text.chars();
        match chars.next() {
            Some(first) if first.is_alphabetic() || first == '_' || first == '$' => {}
            _ => return false,
        }
        chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
    }

    /// The text of a string or a template literal, and whether it is a template with no
    /// substitution (`isNoSubstitutionTemplateLiteral`).
    fn literal_name(token: &Token<'_>) -> Option<(String, bool)> {
        match token.kind {
            Kind::Str => {
                let inner = token.text.get(1..token.text.len().checked_sub(1)?)?;
                Some((inner.to_string(), false))
            }
            Kind::Template => {
                let inner = token.text.strip_prefix('`')?.strip_suffix('`')?;
                if inner.contains("${") {
                    None
                } else {
                    Some((inner.to_string(), true))
                }
            }
            _ => None,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn codes(found: &[UiSyntaxDiagnostic]) -> Vec<(&'static str, &'static str)> {
            found
                .iter()
                .map(|finding| (finding.severity, finding.code))
                .collect()
        }

        fn resources(names: &[&str]) -> BTreeSet<String> {
            names.iter().map(|name| name.to_string()).collect()
        }

        /// `10905109`: the argument must be a `@Builder` function of this file. A non-identifier
        /// argument reports too, and the message names the callee, not the argument.
        #[test]
        fn a_wrap_builder_argument_must_name_a_builder_function() {
            let source = "let a = wrapBuilder(notDeclared);\nlet b = wrapBuilder(declared);\nlet c = mutableBuilder(1);\n";
            let builders = vec!["declared".to_string()];
            let found = diagnostics(source, &builders, &ProjectSwitches::default());
            assert_eq!(
                codes(&found),
                vec![("ERROR", "10905109"), ("ERROR", "10905109")]
            );
            assert_eq!(
                found[0].message,
                "The wrapBuilder's parameter should be '@Builder' function."
            );
            let first = found[0].position.expect("anchored at the call");
            assert_eq!((first.line, first.column), (1, 9));
            assert_eq!(
                found[1].message,
                "The mutableBuilder's parameter should be '@Builder' function."
            );
        }

        /// `10905335` only for a `builder:` with **no** initializer inside
        /// `new CustomDialogController({…})`; an initialized `builder:` is the legal path and a
        /// `builder` outside that controller is not this code's business.
        #[test]
        fn only_an_uninitialized_builder_property_reports_10905335() {
            let source = "private d = new CustomDialogController({\n    builder: MyDialog(),\n});\nprivate e = new CustomDialogController({\n    builder:\n});\nconst other = { builder: undefined };\n";
            let found = diagnostics(source, &[], &ProjectSwitches::default());
            assert_eq!(codes(&found), vec![("ERROR", "10905335")]);
            assert_eq!(
                found[0].message,
                "The builder should be initialized with a @CustomDialog Component."
            );
            let position = found[0].position.expect("anchored at the property");
            assert_eq!((position.line, position.column), (5, 5));
        }

        /// The card table is process-wide (the assembly publishes it once per module), so the
        /// tests that publish and read it take turns.
        static CARD_TABLE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

        /// A module tree whose only widget page is `ets/widget/pages/WidgetCard.ets`, published
        /// the way the assembly publishes it.
        fn publish_one_widget_page() -> std::path::PathBuf {
            use crate::support::config::FormDef;
            let root =
                std::env::temp_dir().join(format!("hvolt-ui-switches-{}", std::process::id()));
            let ets = root.join("src/main/ets");
            std::fs::create_dir_all(ets.join("widget/pages")).expect("mkdir");
            std::fs::write(ets.join("widget/pages/WidgetCard.ets"), "struct Card {}\n")
                .expect("write");
            crate::build::ets_assemble::publish_card_pages(
                &ets,
                &[FormDef {
                    name: "card".to_string(),
                    display_name: String::new(),
                    description: String::new(),
                    src: "./ets/widget/pages/WidgetCard.ets".to_string(),
                    ui_syntax: "arkts".to_string(),
                    window: None,
                    color_mode: "auto".to_string(),
                    is_dynamic: false,
                    is_default: false,
                    update_enabled: false,
                    scheduled_update_time: None,
                    update_duration: None,
                    default_dimension: String::new(),
                    support_dimensions: Vec::new(),
                }],
            );
            root
        }

        /// The card gate comes from the module's widget definitions, one code per judgement:
        /// `10906218` (`@Entry({…})` on a card page), `10905215` (a storage decorator) and
        /// `10905216` (a forbidden component) all report for the widget page and stay silent for
        /// a page the module does not declare as a widget.
        #[test]
        fn the_card_gate_comes_from_the_module_widgets() {
            let _turn = CARD_TABLE_LOCK
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let root = publish_one_widget_page();

            let widget = ProjectSwitches::for_file("ets/widget/pages/WidgetCard.ets");
            assert!(widget.card, "the module declares this page as a widget");
            assert!(!widget.preview && !widget.accelerate_preview);
            assert!(
                widget.partial_update,
                "hvolt always lowers in partial-update mode"
            );

            let source = "@Entry({ storage: store })\n@Component\nstruct WidgetCard {\n  \
                          @StorageLink('theme') theme: string = ''\n\n  build() {\n    \
                          Web({ src: 'x' })\n  }\n}\n";
            let found = diagnostics(source, &[], &widget);
            assert_eq!(
                codes(&found),
                vec![
                    ("ERROR", "10906218"),
                    ("ERROR", "10905215"),
                    ("ERROR", "10905216")
                ],
                "{:?}",
                found.iter().map(|f| f.code).collect::<Vec<_>>()
            );
            assert_eq!(
                found[0].message,
                "'@Entry' doesn't support {} parameter in card"
            );
            assert_eq!(found[1].message, "Card page cannot use @StorageLink");
            assert_eq!(found[2].message, "Card page cannot use the component Web.");

            let page = ProjectSwitches::for_file("ets/pages/Index.ets");
            assert!(!page.card, "a page that is not a widget is not a card page");
            assert_eq!(codes(&diagnostics(source, &[], &page)), vec![]);

            crate::build::ets_assemble::publish_card_pages(&root.join("src/main/ets"), &[]);
            let _ = std::fs::remove_dir_all(&root);
        }

        /// `10906217` and `10906401` gate on switches no hvolt build can supply, so `for_file`
        /// leaves them `false` even on a card page: a `$r(…)` in a widget page stays silent, and
        /// `10906401` does not swallow `10906334`'s resources gate either.
        #[test]
        fn the_preview_switches_have_no_source() {
            let _turn = CARD_TABLE_LOCK
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let root = publish_one_widget_page();
            let switches = ProjectSwitches::for_file("ets/widget/pages/WidgetCard.ets");
            assert!(switches.card);
            assert!(!switches.preview, "projectConfig.isPreview is a build mode");
            assert!(
                !switches.accelerate_preview,
                "only the IDE's preview pipe sets it"
            );
            let source = "let icon = $r('app.media.icon');\n@Entry({ storage: store })\n\
                          @Component\nstruct WidgetCard {}\n";
            assert_eq!(
                codes(&diagnostics(source, &[], &switches)),
                vec![("ERROR", "10906218")]
            );
            // The published widget table never leaks into the switch-less default.
            assert!(!ProjectSwitches::default().card);
            crate::build::ets_assemble::publish_card_pages(&root.join("src/main/ets"), &[]);
            let _ = std::fs::remove_dir_all(&root);
        }

        /// `10905216` / `10905215` are card-page codes: the same file reports nothing when the
        /// card gate is closed. The decorator message drops the arguments and has no period.
        #[test]
        fn the_card_codes_need_the_card_gate_and_keep_the_message_shape() {
            let source = "Web({ src: 'x' })\nText('a')\n@StorageLink('theme') theme: string = '';\n@State count: number = 0;\n";
            let closed = diagnostics(source, &[], &ProjectSwitches::default());
            assert_eq!(codes(&closed), vec![]);

            let card = ProjectSwitches {
                card: true,
                ..Default::default()
            };
            let found = diagnostics(source, &[], &card);
            assert_eq!(
                codes(&found),
                vec![("ERROR", "10905216"), ("ERROR", "10905215")]
            );
            assert_eq!(found[0].message, "Card page cannot use the component Web.");
            assert_eq!(found[1].message, "Card page cannot use @StorageLink");
            let component = found[0].position.expect("anchored at the name");
            assert_eq!((component.line, component.column), (1, 1));
            let decorator = found[1].position.expect("anchored at the decorator");
            assert_eq!((decorator.line, decorator.column), (3, 1));
        }

        /// `10906217` / `10906218`: one message, two codes, split by the branch that reached
        /// `createEntryNode` — the preview branch versus the ordinary entry branch.
        #[test]
        fn the_entry_object_parameter_splits_on_the_preview_branch() {
            let source = "@Entry({ storage: store })\n@Component\nstruct Index {}\n";
            let ordinary = ProjectSwitches {
                card: true,
                ..Default::default()
            };
            let found = diagnostics(source, &[], &ordinary);
            assert_eq!(codes(&found), vec![("ERROR", "10906218")]);

            let preview = ProjectSwitches {
                card: true,
                preview: true,
                ..Default::default()
            };
            let found = diagnostics(source, &[], &preview);
            assert_eq!(codes(&found), vec![("ERROR", "10906217")]);

            // The two messages are byte-identical, and both anchor at the `@Entry` decorator.
            let message = "'@Entry' doesn't support {} parameter in card";
            assert_eq!(found[0].message, message);
            let position = found[0].position.expect("anchored at the decorator");
            assert_eq!((position.line, position.column), (1, 1));

            // Without `partialUpdateMode` neither branch is taken.
            let full_update = ProjectSwitches {
                card: true,
                partial_update: false,
                ..Default::default()
            };
            assert_eq!(codes(&diagnostics(source, &[], &full_update)), vec![]);
        }

        /// `10906334`: the sixth argument decides the severity — a backtick-quoted name with no
        /// substitution is a WARN, a quoted string an ERROR. A name missing from the resource
        /// index is the `10903329`/`10903330`/`10903331` family instead, so it reports nothing
        /// here, and a supported type reports nothing either.
        #[test]
        fn an_unsupported_resource_type_is_a_warning_only_for_a_template() {
            let index = resources(&["app.profile.main"]);
            let source = "let a = $r('app.profile.main');\nlet b = $r(`app.profile.main`);\nlet c = $r('app.media.icon');\nlet d = $r('app.profile.missing');\n";
            let switches = ProjectSwitches {
                resources: Some(&index),
                ..Default::default()
            };
            let found = diagnostics(source, &[], &switches);
            assert_eq!(
                codes(&found),
                vec![("ERROR", "10906334"), ("WARN", "10906334")]
            );
            assert_eq!(
                found[0].message,
                "The resource type 'profile' is not supported."
            );
            assert_eq!(
                found[1].message,
                "The resource type 'profile' is not supported."
            );
            let error = found[0].position.expect("anchored at the call");
            assert_eq!((error.line, error.column), (1, 9));
            let warning = found[1].position.expect("anchored at the call");
            assert_eq!((warning.line, warning.column), (2, 9));

            // No resource index: the existence half of the precheck cannot be judged, so the
            // code stays silent rather than reporting a type for a name that may not exist.
            assert_eq!(
                codes(&diagnostics(source, &[], &ProjectSwitches::default())),
                vec![]
            );
        }

        /// `10906401` is a file-level log: no line, no column, and it only appears in the
        /// accelerate-preview mode, and only for a file that takes a resource value.
        #[test]
        fn accelerate_preview_is_a_file_level_log() {
            let source = "let a = $r('app.media.icon');\n";
            let accelerate = ProjectSwitches {
                accelerate_preview: true,
                ..Default::default()
            };
            let found = diagnostics(source, &[], &accelerate);
            assert_eq!(codes(&found), vec![("ERROR", "10906401")]);
            assert!(
                found[0].position.is_none(),
                "no pos in the reference's record"
            );
            assert_eq!(
                found[0].line("ets/pages/Index.ets"),
                "ERROR 10906401 ets/pages/Index.ets:-:- not support AcceleratePreview"
            );
            assert_eq!(
                codes(&diagnostics("let a = 1;\n", &[], &accelerate)),
                vec![],
                "no resource value, no message"
            );
            assert_eq!(
                codes(&diagnostics(source, &[], &ProjectSwitches::default())),
                vec![],
                "the code is gated on isAcceleratePreview"
            );
        }

        /// `10904336` keeps the entries `navigation_init` drops, one file-level message each.
        #[test]
        fn an_undeclared_router_build_function_is_a_file_level_log() {
            let page = "test/process_ui_syntax/10904336.ets";
            super::super::set_router_map(&[
                crate::build::deps::pipeline::RouterMapEntry {
                    name: "declaredPage".to_string(),
                    build_function: "declaredBuilder".to_string(),
                    page_source_file: page.to_string(),
                },
                crate::build::deps::pipeline::RouterMapEntry {
                    name: "missingPage".to_string(),
                    build_function: "missingBuilder".to_string(),
                    page_source_file: page.to_string(),
                },
            ]);
            let messages = unregistered_router_build_functions(page, &["declaredBuilder"]);
            assert_eq!(
                messages,
                vec![
                    "The buildFunction 'missingBuilder' configured in the routerMap json file \
                     does not exist."
                        .to_string()
                ]
            );
            let diagnostic =
                UiSyntaxDiagnostic::file_level("ERROR", "10904336", messages[0].clone());
            assert!(
                diagnostic.position.is_none(),
                "no pos in the reference's record"
            );
            assert_eq!(
                diagnostic.line("ets/pages/Index.ets"),
                "ERROR 10904336 ets/pages/Index.ets:-:- The buildFunction 'missingBuilder' \
                 configured in the routerMap json file does not exist."
            );
            // A page the map does not name has nothing to register and nothing to report.
            assert!(unregistered_router_build_functions("elsewhere.ets", &[]).is_empty());
        }

        /// `10905214` is deliberately unimplemented: `validatorCard`'s `CARD_LOG_TYPE_IMPORT`
        /// case has no caller anywhere in the shipped loader, so a card page's `import` reports
        /// nothing. Locking the reading keeps a future change from inventing a trigger.
        #[test]
        fn a_card_page_import_reports_nothing() {
            let source =
                "import { util } from '../common/util';\n@Entry\n@Component\nstruct Index {}\n";
            let card = ProjectSwitches {
                card: true,
                ..Default::default()
            };
            let found = diagnostics(source, &[], &card);
            assert_eq!(codes(&found), vec![]);
            assert!(
                !found.iter().any(|finding| finding.code == "10905214"),
                "CARD_LOG_TYPE_IMPORT has no caller in the shipped loader"
            );
        }
    }
}

// ── the text-only entry ────────────────────────────────────────────────────────────
//
// P4 batch 3 moved the component reader's six tables onto the typed tree, which left the
// masking pass answering one thing: its text. `mask_source_only` is that answer, and the claim
// it makes is one line — "the same edits, in the same order, so the same bytes". A guard put
// on the wrong side of an `edits.push` breaks it, which is why the claim is measured over the
// corpus rather than on one fixture.

#[cfg(test)]
mod mask_source_gate {
    use std::path::{Path, PathBuf};

    fn ets_files() -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                // `symlink_metadata`, not `is_dir()`: `fixtures/configuration-page/project`
                // holds a link that points at itself, and following it counts 2519 files.
                let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if metadata.is_dir() {
                    walk(&path, out);
                } else if metadata.is_file()
                    && path.extension().and_then(|extension| extension.to_str()) == Some("ets")
                {
                    out.push(path);
                }
            }
        }
        let mut out = Vec::new();
        walk(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures"),
            &mut out,
        );
        out.sort();
        out
    }

    /// Every corpus file, both entries, byte-for-byte the same text.
    #[test]
    fn the_text_only_entry_answers_the_masked_text() {
        let mut files = 0usize;
        let mut differing: Vec<String> = Vec::new();
        for path in ets_files() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            files += 1;
            let with_tables = super::mask_builder_decorators_with_locals(&source).source;
            let text_only = super::mask_source_only(&source);
            if with_tables != text_only {
                let at = with_tables
                    .bytes()
                    .zip(text_only.bytes())
                    .position(|(left, right)| left != right);
                differing.push(format!("{} (first difference: {at:?})", path.display()));
            }
        }
        println!("MASK-SOURCE files={files} differences={}", differing.len());
        assert!(
            differing.is_empty(),
            "{} of {files} files differ: {differing:?}",
            differing.len()
        );
        assert_eq!(files, 1759, "the corpus is the one the other gates measure");
    }
}

// ---------------------------------------------------------------------------
// The generated ui-syntax declarations, as AIM nodes (task-292 / ⑦-U, ruled A).
//
// R7C switches the expansion to `AimFile`; until then the builders below have no production
// caller and are held to the text emitters by the `navigation_init_equivalence` gate. The debt
// is registered in `ROWAN-R7-UI.md`.
// ---------------------------------------------------------------------------

use crate::build::stage::process_component_class::{
    aim_assign, aim_block, aim_call, aim_expr, aim_ident, aim_member, aim_numeric, aim_span,
    aim_string, aim_this,
};

/// The `NavigationBuilderRegister` block a file's end carries, as AIM
/// (`createNavigationInit`, process_ui_syntax.js).
///
/// The rule and its data are the text emitter's own (`navigation_init`): only the pairs whose
/// `buildFunction` is a global `@Builder` function are registered, and they go into one IIFE
/// per file. The construction states the same call shape; nothing here reads generated text.
#[allow(dead_code)] // ⑦-U 过渡：R7C 接生产前只由等价门禁调用（ROWAN-R7-UI.md 登记）
pub(crate) fn navigation_init_aim(page: &str, declared: &[&str]) -> Option<aim::Statement> {
    let map = router_map().read().ok()?;
    let entries = map.get(page)?;
    let calls: Vec<aim::Statement> = entries
        .iter()
        .filter(|entry| declared.contains(&entry.build_function.as_str()))
        .map(|entry| {
            crate::build::stage::process_component_class::aim_expr(aim_call(
                aim_ident("NavigationBuilderRegister"),
                vec![
                    aim_string(&entry.name),
                    aim_call(
                        aim_ident("wrapBuilder"),
                        vec![aim_ident(&entry.build_function)],
                    ),
                ],
            ))
        })
        .collect();
    if calls.is_empty() {
        return None;
    }
    let register_test = crate::build::stage::process_component_class::aim_binary(
        aim::Expression::Unary(aim::UnaryExpression {
            operator: "typeof".to_string(),
            argument: Box::new(aim_ident("NavigationBuilderRegister")),
            span: aim_span(),
        }),
        "===",
        aim_string("function"),
    );
    let body = crate::build::stage::process_component_class::aim_block(vec![aim::Statement::If(
        aim::IfStatement {
            test: register_test,
            consequent: Box::new(aim::Statement::Block(aim_block(calls))),
            alternate: None,
            span: aim_span(),
        },
    )]);
    let function = aim::Expression::Function(aim::FunctionExpression {
        name: None,
        params: Vec::new(),
        return_type_facts: aim::TypeFacts::none(),
        body,
        is_async: false,
        is_generator: false,
        span: aim_span(),
    });
    let callee = aim::Expression::Parenthesized(aim::ParenthesizedExpression {
        expression: Box::new(function),
        span: aim_span(),
    });
    Some(aim::Statement::Expression(aim::ExpressionStatement {
        expression: aim_call(callee, Vec::new()),
        span: aim_span(),
    }))
}

/// The `@AnimatableExtend` helper as AIM: the function `processAnimatableExtend`
/// (`process_ui_syntax.js`) builds, with the attribute writes taking their arguments from the
/// typed tree's chain.
///
/// Shape, from `emit_animatable_extend`:
/// `[export ]function {name}({params}, elmtId, isInitialRender, parent): void {`
/// `  if (isInitialRender) { {comp}.createAnimatableProperty("{name}", p…, (params) => {`
/// `    ViewStackProcessor.StartGetAccessRecordingFor(elmtId);`
/// `    ViewStackProcessor.GetAndPushFrameNode("{comp}", elmtId); <writes>`
/// `    ViewStackProcessor.StopGetAccessRecording(); parent.finishUpdateFunc(elmtId);`
/// `  }); <writes> } else { {comp}.updateAnimatableProperty("{name}", p…); }`
///
/// A declaration whose parameter list is outside a plain typed name, and a chain the payload
/// cannot answer, are refused rather than guessed.
#[allow(dead_code)] // ⑦-U 过渡：R7C 接生产前只由等价门禁调用（ROWAN-R7-UI.md 登记）
pub(crate) fn animatable_extend_aim(
    declaration: &crate::build::lower::ets2aim::payload::DeclarativeDeclaration,
    comp: &str,
) -> Option<aim::Statement> {
    let params = extend_params_aim(&declaration.params_text)?;
    let mut param_names: Vec<aim::Expression> = Vec::with_capacity(params.len());
    for parameter in &params {
        let aim::BindingPattern::Identifier(name) = &parameter.binding else {
            return None;
        };
        param_names.push(aim_ident(name));
    }
    let mut writes: Vec<aim::Statement> = Vec::with_capacity(declaration.chain.len());
    for link in &declaration.chain {
        writes.push(aim_expr(aim_call(
            aim_member(aim_ident(comp), &link.name),
            link.arguments.clone(),
        )));
    }
    // The registration callback the first render runs: the frame recording brackets one copy
    // of the writes.
    let mut callback: Vec<aim::Statement> = Vec::new();
    callback.push(aim_expr(aim_call(
        aim_member(
            aim_ident(pre_define::VIEW_STACK_PROCESSOR),
            pre_define::STARTGETACCESSRECORDINGFOR,
        ),
        vec![aim_ident(pre_define::ELMTID)],
    )));
    callback.push(aim_expr(aim_call(
        aim_member(
            aim_ident(pre_define::VIEW_STACK_PROCESSOR),
            pre_define::GET_AND_PUSH_FRAME_NODE,
        ),
        vec![aim_string(comp), aim_ident(pre_define::ELMTID)],
    )));
    callback.extend(writes.iter().cloned());
    callback.push(aim_expr(aim_call(
        aim_member(
            aim_ident(pre_define::VIEW_STACK_PROCESSOR),
            pre_define::STOPGETACCESSRECORDING,
        ),
        Vec::new(),
    )));
    callback.push(aim_expr(aim_call(
        aim_member(
            aim_ident(pre_define::COMPONENT_CONSTRUCTOR_PARENT),
            pre_define::FINISH_UPDATE_FUNC,
        ),
        vec![aim_ident(pre_define::ELMTID)],
    )));
    let callback_arrow = aim::Expression::Arrow(aim::ArrowFunctionExpression {
        params: params.clone(),
        return_type_facts: aim::TypeFacts::none(),
        body: aim::ArrowBody::Block(aim_block(callback)),
        is_async: false,
        span: aim_span(),
    });
    let mut create_arguments: Vec<aim::Expression> = Vec::with_capacity(param_names.len() + 2);
    create_arguments.push(aim_string(&declaration.name));
    create_arguments.extend(param_names.iter().cloned());
    create_arguments.push(callback_arrow);
    let mut then_body: Vec<aim::Statement> = Vec::new();
    then_body.push(aim_expr(aim_call(
        aim_member(aim_ident(comp), pre_define::CREATE_ANIMATABLE_PROPERTY),
        create_arguments,
    )));
    then_body.extend(writes.iter().cloned());
    let mut update_arguments: Vec<aim::Expression> = Vec::with_capacity(param_names.len() + 1);
    update_arguments.push(aim_string(&declaration.name));
    update_arguments.extend(param_names.iter().cloned());
    let else_body: Vec<aim::Statement> = vec![aim_expr(aim_call(
        aim_member(aim_ident(comp), pre_define::UPDATE_ANIMATABLE_PROPERTY),
        update_arguments,
    ))];
    // An empty chain is an empty body: `emit_animatable_extend` returns before writing the
    // `if (isInitialRender)` block when the declaration declares no attribute write.
    let body = if declaration.chain.is_empty() {
        Vec::new()
    } else {
        vec![aim::Statement::If(aim::IfStatement {
            test: aim_ident(pre_define::ISINITIALRENDER),
            consequent: Box::new(aim::Statement::Block(aim_block(then_body))),
            alternate: Some(Box::new(aim::Statement::Block(aim_block(else_body)))),
            span: aim_span(),
        })]
    };
    let mut signature = params;
    for extra in [
        pre_define::ELMTID,
        pre_define::ISINITIALRENDER,
        pre_define::COMPONENT_CONSTRUCTOR_PARENT,
    ] {
        signature.push(aim::Parameter {
            binding: aim::BindingPattern::Identifier(extra.to_string()),
            type_facts: aim::TypeFacts::none(),
            default: None,
            rest: false,
            optional: false,
            accessibility: None,
            readonly: false,
            is_override: false,
            span: aim_span(),
        });
    }
    let function = aim::FunctionDeclaration {
        name: declaration.name.clone(),
        is_declare: false,
        params: signature,
        return_type_facts: aim::TypeFacts {
            descriptor: Some(crate::aim::types::descriptor_from_text("void")),
            references: Vec::new(),
        },
        body: Some(aim_block(body)),
        is_async: false,
        is_generator: false,
        decorators: Vec::new(),
        directives: aim::DirectiveFlags::default(),
        span: aim_span(),
    };
    let element = aim::Declaration::Function(function);
    if !declaration.exported {
        return Some(aim::Statement::Declaration(element));
    }
    Some(aim::Statement::ModuleDeclaration(
        aim::ModuleDeclaration::ExportNamed(aim::ExportNamedDeclaration {
            declaration: Some(Box::new(element)),
            specifiers: Vec::new(),
            source: None,
            type_only: false,
            span: aim_span(),
        }),
    ))
}

/// The `@Extend` helper as AIM: `function __{comp}__{name}({params}): void { ... }`
/// (`process_ui_syntax.js` `processExtend`), with every attribute write taking its arguments
/// from the typed tree's chain instead of the emitter's argument text.
///
/// The chain is the declaration's own (`payload::declarative_declarations`, matched by the
/// source offset `ets::ExtendFn::source_order` carries); a declaration the payload cannot
/// answer, a chain shorter or longer than the emitter's body, and a parameter list beyond a
/// plain typed name (a default, a rest, a destructuring) are refused rather than guessed.
#[allow(dead_code)] // ⑦-U 过渡：R7C 接生产前只由等价门禁调用（ROWAN-R7-UI.md 登记）
pub(crate) fn extend_aim(
    extend: &ExtendFn,
    declarations: &[crate::build::lower::ets2aim::payload::DeclarativeDeclaration],
) -> Option<aim::Statement> {
    let declaration = declarations
        .iter()
        .find(|declaration| {
            declaration.start == extend.source_order && declaration.name == extend.name
        })
        .or_else(|| {
            declarations
                .iter()
                .find(|declaration| declaration.name == extend.name)
        })?;
    if declaration.chain.len() != extend.body.len() {
        return None;
    }
    let params = extend_params_aim(&extend.params_text)?;
    let mut statements = Vec::with_capacity(declaration.chain.len());
    for link in &declaration.chain {
        statements.push(aim_expr(aim_call(
            aim_member(aim_ident(&extend.comp), &link.name),
            link.arguments.clone(),
        )));
    }
    let function = aim::FunctionDeclaration {
        name: format!("__{}__{}", extend.comp, extend.name),
        is_declare: false,
        params,
        return_type_facts: aim::TypeFacts {
            descriptor: Some(crate::aim::types::descriptor_from_text("void")),
            references: Vec::new(),
        },
        body: Some(aim_block(statements)),
        is_async: false,
        is_generator: false,
        decorators: Vec::new(),
        directives: aim::DirectiveFlags::default(),
        span: aim_span(),
    };
    Some(aim::Statement::Declaration(aim::Declaration::Function(
        function,
    )))
}

/// The helper's parameter list as AIM: `size: number` keeps its written type through the same
/// text projection the constructor base uses (`aim::types::descriptor_from_text`), because the
/// payload layer has no parameter-type reader.
fn extend_params_aim(text: &str) -> Option<Vec<aim::Parameter>> {
    let text = text.trim();
    if text.is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    for part in crate::build::lex::split_top_level_commas(text) {
        let part = part.trim();
        if part.is_empty() {
            return None;
        }
        let (head, type_text) = match part.split_once(':') {
            Some((head, tail)) => (head.trim(), Some(tail.trim())),
            None => (part, None),
        };
        let optional = head.ends_with('?');
        let head = head.trim_end_matches('?').trim();
        if head.is_empty()
            || head.starts_with("...")
            || !head.chars().all(|character| {
                character.is_alphanumeric() || character == '_' || character == '$'
            })
        {
            return None;
        }
        let type_facts = match type_text {
            Some(type_text) if !type_text.is_empty() => {
                // A default initializer (`size: number = 1`) is not a type fact this shape
                // carries -- but `=>` is a function type, not a default (`onClose: () => void`),
                // so only a top-level assignment `=` refuses.
                if has_default_initializer(type_text) {
                    return None;
                }
                aim::TypeFacts {
                    descriptor: Some(crate::aim::types::descriptor_from_text(type_text)),
                    references: Vec::new(),
                }
            }
            _ => aim::TypeFacts::none(),
        };
        out.push(aim::Parameter {
            binding: aim::BindingPattern::Identifier(head.to_string()),
            type_facts,
            default: None,
            rest: false,
            optional,
            accessibility: None,
            readonly: false,
            is_override: false,
            span: aim_span(),
        });
    }
    Some(out)
}

#[cfg(test)]
mod navigation_init_equivalence {
    //! The gate ruled A: the AIM construction of `navigation_init` is held to the text emitter
    //! through the product writer (`ProgramLowering` + `write_program`), `debug = false`.

    use super::*;
    use crate::aim::backend::abc::lower::ProgramLowering;
    use crate::aim::backend::abc::writer::write_program;

    const RECORD: &str = "entry/src/main/ets/pages/Index";
    const PAGE: &str = "pages/Index";

    fn abc_of(file: &aim::AimFile) -> Vec<u8> {
        let mut lowering = ProgramLowering::new();
        lowering.push(file, RECORD).expect("the AIM must lower");
        write_program(&lowering.finish().program).expect("the program must write")
    }

    fn aim_file(statements: Vec<aim::Statement>) -> aim::AimFile {
        aim::AimFile {
            directives: Vec::new(),
            statements,
            components: Vec::new(),
            comments: Vec::new(),
        }
    }

    fn parsed(text: &str) -> aim::AimFile {
        crate::build::lower::staged_text::lower(text)
            .unwrap_or_else(|| panic!("the emitter's text must lower:\n{text}"))
    }

    #[test]
    fn the_register_block_matches_the_emitter() {
        set_router_map(&[
            crate::build::deps::pipeline::RouterMapEntry {
                name: "detail".to_string(),
                build_function: "DetailBuilder".to_string(),
                page_source_file: PAGE.to_string(),
            },
            crate::build::deps::pipeline::RouterMapEntry {
                name: "other".to_string(),
                build_function: "OtherBuilder".to_string(),
                page_source_file: PAGE.to_string(),
            },
        ]);
        let direct = navigation_init_aim(PAGE, &["DetailBuilder"]).expect("one entry registers");
        let text = navigation_init(PAGE, &["DetailBuilder"]).expect("the emitter answers too");
        assert_eq!(
            abc_of(&aim_file(vec![direct])),
            abc_of(&parsed(&text)),
            "the construction and the emitter disagree; emitter text:\n{text}"
        );
        assert!(
            navigation_init_aim(PAGE, &[]).is_none(),
            "no declared builder registers nothing"
        );
        assert!(
            navigation_init_aim("pages/Absent", &["DetailBuilder"]).is_none(),
            "a page outside the map registers nothing"
        );
    }
}

#[cfg(test)]
mod extend_equivalence {
    //! In-situ gate (ruled A): the `@Extend` helper built by `extend_aim` takes the place of the
    //! parsed statement **inside the whole expanded file**, and both files go through the product
    //! writer (`ProgramLowering` + `write_program`, `debug = false`).
    //!
    //! In-situ, not isolated: the helper shares the file's literal and string tables, and ⑦-U's
    //! isolated arm measured a two-entry immediate difference that only the whole file can
    //! attribute. This is the arm the final switch is defended by.

    use super::*;
    use crate::aim::backend::abc::lower::ProgramLowering;
    use crate::aim::backend::abc::writer::write_program;

    const RECORD: &str = "entry/src/main/ets/pages/Index";

    fn abc_of(file: &aim::AimFile) -> Vec<u8> {
        let mut lowering = ProgramLowering::new();
        lowering.push(file, RECORD).expect("the AIM must lower");
        write_program(&lowering.finish().program).expect("the program must write")
    }

    fn options() -> crate::build::lower::ets_transpile::TranspileOptions<'static> {
        crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        }
    }

    /// The expanded text through the route the file takes: component first, helper-only second.
    fn expanded(source: &str) -> Option<String> {
        if let Ok(text) =
            crate::build::lower::ets_component::expand_component_file(source, &options())
        {
            return Some(text);
        }
        let kits = std::collections::BTreeMap::new();
        crate::build::lower::ets_component::expand_helpers_only(source, &kits)
            .ok()
            .flatten()
    }

    #[test]
    fn the_extend_helper_matches_the_emitter_in_situ() {
        let mut files = 0usize;
        let mut extends = 0usize;
        let mut compared = 0usize;
        let mut refused: Vec<String> = Vec::new();
        let mut mismatched: Vec<String> = Vec::new();
        let mut entries = std::fs::read_dir("fixtures")
            .expect("the fixtures directory")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        entries.sort();
        for dir in entries {
            let Ok(source) = std::fs::read_to_string(dir.join("input.ets")) else {
                continue;
            };
            let Ok(file) = crate::build::lower::ets_component::read_component_file(&source, &[])
            else {
                continue;
            };
            if file.extends.is_empty() {
                continue;
            }
            let Some(text) = expanded(&source) else {
                continue;
            };
            let Some(text_arm) = crate::build::lower::staged_text::lower(&text) else {
                continue;
            };
            let declarations =
                crate::build::lower::ets2aim::payload::declarative_declarations(&source);
            files += 1;
            // Two `@Extend` declarations may share a name (fixtures/ui-extend-duplicate):
            // each one replaces its own occurrence, in source order, not every occurrence of
            // the name.
            let mut consumed: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            for extend in &file.extends {
                extends += 1;
                let Some(direct) = extend_aim(extend, &declarations) else {
                    refused.push(format!("{}:{} (no payload)", dir.display(), extend.name));
                    continue;
                };
                let name = format!("__{}__{}", extend.comp, extend.name);
                let skip = *consumed.get(&name).unwrap_or(&0);
                let mut seen = 0usize;
                let mut rebuilt = text_arm.clone();
                let mut replaced = false;
                for statement in &mut rebuilt.statements {
                    let is_target = matches!(
                        statement,
                        aim::Statement::Declaration(aim::Declaration::Function(function))
                            if function.name == name
                    );
                    if !is_target {
                        continue;
                    }
                    seen += 1;
                    if seen == skip + 1 {
                        *statement = direct.clone();
                        replaced = true;
                        break;
                    }
                }
                if !replaced {
                    refused.push(format!("{}:{} (occurrence {skip})", dir.display(), name));
                    continue;
                }
                consumed.insert(name.clone(), skip + 1);
                compared += 1;
                if abc_of(&text_arm) != abc_of(&rebuilt) {
                    mismatched.push(format!("{}:{}", dir.display(), name));
                }
            }
        }
        println!(
            "AIM-EXTEND fixtures={files} extends={extends} compared={compared} refused={refused:?} mismatched={mismatched:?}"
        );
        assert!(
            mismatched.is_empty(),
            "{} mismatched: {mismatched:?}",
            mismatched.len()
        );
        assert!(refused.is_empty(), "{} refused: {refused:?}", refused.len());
        assert!(compared >= 4, "only {compared} @Extend helpers compared");
    }
}

#[cfg(test)]
mod animatable_extend_equivalence {
    //! In-situ gate (ruled A): the `@AnimatableExtend` helper built by
    //! `animatable_extend_aim` takes the place of the parsed statement **inside the whole
    //! expanded file**, and both files go through the product writer.

    use super::*;
    use crate::aim::backend::abc::lower::ProgramLowering;
    use crate::aim::backend::abc::writer::write_program;

    const RECORD: &str = "entry/src/main/ets/pages/Index";

    fn abc_of(file: &aim::AimFile) -> Vec<u8> {
        let mut lowering = ProgramLowering::new();
        lowering.push(file, RECORD).expect("the AIM must lower");
        write_program(&lowering.finish().program).expect("the program must write")
    }

    fn options() -> crate::build::lower::ets_transpile::TranspileOptions<'static> {
        crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        }
    }

    fn expanded(source: &str) -> Option<String> {
        if let Ok(text) =
            crate::build::lower::ets_component::expand_component_file(source, &options())
        {
            return Some(text);
        }
        let kits = std::collections::BTreeMap::new();
        crate::build::lower::ets_component::expand_helpers_only(source, &kits)
            .ok()
            .flatten()
    }

    fn is_function(statement: &aim::Statement, name: &str) -> bool {
        match statement {
            aim::Statement::Declaration(aim::Declaration::Function(function)) => {
                function.name == name
            }
            aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(export)) => {
                matches!(
                    export.declaration.as_deref(),
                    Some(aim::Declaration::Function(function)) if function.name == name
                )
            }
            _ => false,
        }
    }

    #[test]
    fn the_animatable_extend_helper_matches_the_emitter_in_situ() {
        let mut files = 0usize;
        let mut declarations_total = 0usize;
        let mut compared = 0usize;
        let mut refused: Vec<String> = Vec::new();
        let mut mismatched: Vec<String> = Vec::new();
        let mut entries = std::fs::read_dir("fixtures")
            .expect("the fixtures directory")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        entries.sort();
        for dir in entries {
            let Ok(source) = std::fs::read_to_string(dir.join("input.ets")) else {
                continue;
            };
            let Ok(file) = crate::build::lower::ets_component::read_component_file(&source, &[])
            else {
                continue;
            };
            if file.animatable_extends.is_empty() {
                continue;
            }
            let Some(text) = expanded(&source) else {
                continue;
            };
            let Some(text_arm) = crate::build::lower::staged_text::lower(&text) else {
                continue;
            };
            let declarations =
                crate::build::lower::ets2aim::payload::declarative_declarations(&source);
            files += 1;
            let mut consumed: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            for (comp, name) in &file.animatable_extends {
                declarations_total += 1;
                let Some(declaration) = declarations.iter().find(|declaration| {
                    &declaration.name == name
                        && declaration
                            .decorators
                            .iter()
                            .any(|decorator| decorator == "AnimatableExtend")
                }) else {
                    refused.push(format!("{}:{name} (no payload)", dir.display()));
                    continue;
                };
                let Some(direct) = animatable_extend_aim(declaration, comp) else {
                    refused.push(format!("{}:{name} (construction)", dir.display()));
                    continue;
                };
                let skip = *consumed.get(name).unwrap_or(&0);
                let mut seen = 0usize;
                let mut rebuilt = text_arm.clone();
                let mut replaced = false;
                for statement in &mut rebuilt.statements {
                    if !is_function(statement, name) {
                        continue;
                    }
                    seen += 1;
                    if seen == skip + 1 {
                        *statement = direct.clone();
                        replaced = true;
                        break;
                    }
                }
                if !replaced {
                    refused.push(format!("{}:{name} (occurrence {skip})", dir.display()));
                    continue;
                }
                consumed.insert(name.clone(), skip + 1);
                compared += 1;
                if abc_of(&text_arm) != abc_of(&rebuilt) {
                    mismatched.push(format!("{}:{name}", dir.display()));
                }
            }
        }
        println!(
            "AIM-ANIMATABLE fixtures={files} declarations={declarations_total} compared={compared} refused={refused:?} mismatched={mismatched:?}"
        );
        assert!(
            mismatched.is_empty(),
            "{} mismatched: {mismatched:?}",
            mismatched.len()
        );
        assert!(refused.is_empty(), "{} refused: {refused:?}", refused.len());
        assert!(
            compared >= 8,
            "only {compared} @AnimatableExtend helpers compared"
        );
    }
}

/// The `@Builder function` as AIM: `[export ]function {name}({params}, parent = null) { … }`
/// (`process_ui_syntax.js` `parseGlobalBuilderParams` + `process_component_build.js`'s builder
/// body walker).
///
/// The body is the declaration's own frame tree (`ets2aim::payload::body`), walked into the
/// statements the view protocol runs by [`crate::build::lower::ets2aim::frames`]; nothing here
/// reads the emitter's masked body text. A body whose frames reach a shape the walker refuses,
/// a parameter list beyond a plain typed name, and a `@Styles` call whose body the payload
/// cannot answer are all refused rather than guessed.
#[allow(dead_code)] // ⑦-U 过渡：R7C 接生产前只由等价门禁调用（ROWAN-R7-UI.md 登记）
pub(crate) fn builder_aim(
    builder: &Builder,
    extends: &[ExtendFn],
    styles: &[StyleFn],
    declarations: &[crate::build::lower::ets2aim::payload::DeclarativeDeclaration],
) -> Option<aim::Statement> {
    let declaration = declarations.iter().find(|declaration| {
        declaration.name == builder.name
            && declaration
                .decorators
                .iter()
                .any(|name| name == "Builder" || name == "LocalBuilder")
    })?;
    let mut params = extend_params_aim(&params_text(&builder.params))?;
    // A `@Builder function` takes the parent as a trailing parameter the reference always adds
    // (`parent = null`), so every child construction inside the body is handed it.
    params.push(aim::Parameter {
        binding: aim::BindingPattern::Identifier(
            pre_define::COMPONENT_CONSTRUCTOR_PARENT.to_string(),
        ),
        type_facts: aim::TypeFacts::none(),
        default: Some(aim::Expression::Null(aim::NullLiteral { span: aim_span() })),
        rest: false,
        optional: false,
        accessibility: None,
        readonly: false,
        is_override: false,
        span: aim_span(),
    });
    // `parseGlobalBuilderParams` records a `firstParam` only for a builder that declares
    // **one** parameter; that name is captured across a re-render.
    let capture = (builder.params.len() == 1)
        .then(|| {
            builder
                .params
                .first()
                .and_then(|param| parameter_name(param))
        })
        .flatten();
    // The file-level `@Styles` table: a top-level `@Builder function` belongs to no struct, so
    // only the declarations no struct owns are in reach (`comp` empty), and their bodies come
    // from the typed tree, not the emitter's argument text.
    let mut style_bodies: Vec<crate::build::lower::ets2aim::frames::StyleBody> = Vec::new();
    for style in styles.iter().filter(|style| style.comp.is_empty()) {
        let body = declarations.iter().find(|declaration| {
            declaration.name == style.name
                && declaration.decorators.iter().any(|name| name == "Styles")
        })?;
        style_bodies.push(crate::build::lower::ets2aim::frames::StyleBody {
            name: style.name.clone(),
            chain: body.chain.clone(),
        });
    }
    // The builder set a child's params object re-points (`builderLikeCollection`,
    // `process_component_build.rs::with_builder_params`): this construction is a file-level
    // `@Builder function`, so its reach is the file's own declarative `@Builder` /
    // `@LocalBuilder` functions -- the struct-owned builders and `@BuilderParam` fields belong
    // to a component, and a file-level helper has none.
    let builders: Vec<String> = declarations
        .iter()
        .filter(|declaration| {
            declaration
                .decorators
                .iter()
                .any(|name| name == "Builder" || name == "LocalBuilder")
        })
        .map(|declaration| declaration.name.clone())
        .collect();
    let mut statements = crate::build::lower::ets2aim::frames::body(
        &declaration.body,
        &crate::build::lower::ets2aim::frames::Tables {
            extends,
            styles,
            style_bodies: &style_bodies,
            builders: &builders,
            // `object_state_members` of the enclosing struct: a `@Builder function` belongs to
            // no struct, so no member of it can be an `@Observed` object field.
            objects: &[],
        },
        crate::build::lower::ets2aim::frames::Layout {
            capture: capture.as_deref(),
            // A file-level `@Builder function` renders into its caller's view stack.
            receiver: crate::build::lower::ets2aim::frames::Receiver::ParentOrThis,
        },
    )?;
    if let Some(capture) = &capture {
        statements.insert(
            0,
            aim::Statement::Declaration(aim::Declaration::Variable(aim::VariableDeclaration {
                kind: aim::VariableKind::Const,
                declarations: vec![aim::VariableDeclarator {
                    binding: aim::BindingPattern::Identifier(format!("__{capture}__")),
                    type_facts: aim::TypeFacts::none(),
                    init: Some(aim_ident(capture)),
                    definite: false,
                    span: aim_span(),
                }],
                is_declare: false,
                span: aim_span(),
            })),
        );
    }
    let function = aim::FunctionDeclaration {
        name: builder.name.clone(),
        is_declare: false,
        params,
        return_type_facts: aim::TypeFacts::none(),
        body: Some(aim_block(statements)),
        is_async: false,
        is_generator: false,
        decorators: Vec::new(),
        directives: aim::DirectiveFlags::default(),
        span: aim_span(),
    };
    let element = aim::Declaration::Function(function);
    if !builder.is_export {
        return Some(aim::Statement::Declaration(element));
    }
    Some(aim::Statement::ModuleDeclaration(
        aim::ModuleDeclaration::ExportNamed(aim::ExportNamedDeclaration {
            declaration: Some(Box::new(element)),
            specifiers: Vec::new(),
            source: None,
            type_only: false,
            span: aim_span(),
        }),
    ))
}

#[cfg(test)]
mod dialog_equivalence {
    //! The dialog arrow: [`custom_dialog_builder_aim`] against [`custom_dialog_builder`]'s text,
    //! both lowered as a module-level `const` and written by the product writer (`debug = false`).
    //!
    //! The corpus route (whole fixture file) needs the assembly's dialog plans, whose site and
    //! controller scan lives in `ets_assemble`; until the pass calls this construction directly
    //! the gate pins the shapes the reference writes: parameters that are `{}`, an object, a
    //! call and an arrow, owners with and without a comment block, page/line/column values, and a
    //! `@ComponentV2` dialog name.

    use super::*;
    use crate::aim::backend::abc::lower::ProgramLowering;
    use crate::aim::backend::abc::writer::write_program;

    const RECORD: &str = "entry/src/main/ets/pages/Index";

    fn abc_of(file: &aim::AimFile) -> Vec<u8> {
        let mut lowering = ProgramLowering::new();
        lowering.push(file, RECORD).expect("the AIM must lower");
        write_program(&lowering.finish().program).expect("the program must write")
    }

    fn expression_of(text: &str) -> aim::Expression {
        let source = format!("const __v = {text};");
        let file = crate::build::lower::staged_text::lower(&source)
            .unwrap_or_else(|| panic!("the fragment must parse: {text}"));
        let aim::Statement::Declaration(aim::Declaration::Variable(variable)) =
            file.statements.into_iter().next().expect("one statement")
        else {
            panic!("not a variable declaration");
        };
        variable
            .declarations
            .into_iter()
            .next()
            .and_then(|declaration| declaration.init)
            .expect("an initializer")
    }

    /// The module-level `const` both arms declare, so one program carries one expression.
    fn module_of(expression: aim::Expression) -> aim::AimFile {
        let span = aim_span();
        aim::AimFile {
            directives: Vec::new(),
            statements: vec![aim::Statement::Declaration(aim::Declaration::Variable(
                aim::VariableDeclaration {
                    kind: aim::VariableKind::Const,
                    declarations: vec![aim::VariableDeclarator {
                        binding: aim::BindingPattern::Identifier("__v".to_string()),
                        type_facts: aim::TypeFacts::none(),
                        init: Some(expression),
                        definite: false,
                        span,
                    }],
                    is_declare: false,
                    span,
                },
            ))],
            components: Vec::new(),
            comments: Vec::new(),
        }
    }

    /// `(component, parameter object text, owner comments, page, line, column)`.
    type Case = (
        &'static str,
        &'static str,
        Vec<String>,
        &'static str,
        usize,
        usize,
    );

    fn cases() -> Vec<Case> {
        vec![
            ("ProbeDialog", "{}", Vec::new(), "pages/Index", 12, 4),
            (
                "ControlButton",
                "{ count: this.count, onAccept: () => this.accept() }",
                vec![
                    "/* 自定义弹框 */".to_string(),
                    "// 配置是否保存弹框 Controller定义".to_string(),
                ],
                "pages/ComponentTest",
                0,
                0,
            ),
            (
                "ThemeDialog",
                "{ theme: this.theme }",
                Vec::new(),
                "",
                1234,
                56,
            ),
            (
                "V2Dialog",
                "{ title: 'x', payload: this.payload }",
                Vec::new(),
                "pages/V2Page",
                7,
                2,
            ),
            ("EmptyParams", "{}", Vec::new(), "pages/Index", 1, 1),
            // Shapes taken from the corpus (arguments as each fixture writes them):
            // `fixtures/comment-leading` — a plain controller member whose comment block sits
            // between `this.` and the name.
            (
                "ProbeDialog",
                "{ title: 'probe' }",
                vec!["/* 自定义弹框 */".to_string(), "// controller 定义".to_string()],
                "pages/Index",
                126,
                4,
            ),
            // `fixtures/configuration-page` — a multi-line object with `$r(…)` calls, member
            // access, and two nested arrow members with statement bodies.
            (
                "CustomConfirmDialog",
                "{ title: $r('app.string.delete_current_configuration'), cancelText: $r('app.string.delete'), cancel: () => { this.isEnableIndexForegroundBlur = false; this.deleteConfig() }, confirm: () => { Xb_ToastUtil.showToast({ message: $r('app.string.click_error_prompt') }) } }",
                Vec::new(),
                "pages/ConfigurationPage",
                727,
                4,
            ),
            // `fixtures/proxy-group-item` — the same shape with a trailing comma inside the object.
            (
                "ProxyCustomDialog",
                "{ cancel: () => { this.onCancel() }, confirm: () => { this.onAccept() }, }",
                Vec::new(),
                "pages/ProxyGroupItem",
                368,
                4,
            ),
            // `fixtures/link-call-site` — plain property arguments (the call site the `@Link`
            // projection rewrites before the arrow is built).
            (
                "LinkDialog",
                "{ linked: this.count, copied: this.flag }",
                Vec::new(),
                "pages/Index",
                14,
                4,
            ),
        ]
    }

    #[test]
    fn the_dialog_arrow_matches_the_emitter() {
        for (component, params_text, comments, page, line, column) in cases() {
            let text = custom_dialog_builder(
                component,
                params_text,
                ControllerOwner {
                    name: "dialogController",
                    comments: &comments,
                },
                page,
                line,
                column,
                "            ",
            );
            let text_arm = module_of(expression_of(&text));
            let direct = custom_dialog_builder_aim(
                component,
                expression_of(params_text),
                ControllerOwner {
                    name: "dialogController",
                    comments: &comments,
                },
                page,
                line,
                column,
            );
            let mine = module_of(direct);
            assert_eq!(
                abc_of(&mine),
                abc_of(&text_arm),
                "{}: the dialog arrow differs",
                component
            );
        }
        println!("AIM-DIALOG cases={}", cases().len());
    }
}

#[cfg(test)]
mod builder_equivalence {
    //! In-situ gate (ruled A): the `@Builder function` built by [`builder_aim`] takes the place
    //! of the parsed statement **inside the whole expanded file**, and both files go through the
    //! product writer (`ProgramLowering` + `write_program`, `debug = false`).
    //!
    //! The in-situ arm is the one that matters for a file-level declaration, for the reason
    //! `extend_equivalence` measured: an isolated class wrapper turns a free function into a
    //! method and changes the literal tables around it.

    use super::*;
    use crate::aim::backend::abc::lower::ProgramLowering;
    use crate::aim::backend::abc::writer::write_program;

    const RECORD: &str = "entry/src/main/ets/pages/Index";

    fn abc_of(file: &aim::AimFile) -> Vec<u8> {
        let mut lowering = ProgramLowering::new();
        lowering.push(file, RECORD).expect("the AIM must lower");
        write_program(&lowering.finish().program).expect("the program must write")
    }

    fn options() -> crate::build::lower::ets_transpile::TranspileOptions<'static> {
        crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        }
    }

    /// The expanded text through the route the file takes: component first, helper-only second.
    fn expanded(source: &str) -> Option<String> {
        if let Ok(text) =
            crate::build::lower::ets_component::expand_component_file(source, &options())
        {
            return Some(text);
        }
        let kits = std::collections::BTreeMap::new();
        crate::build::lower::ets_component::expand_helpers_only(source, &kits)
            .ok()
            .flatten()
    }

    fn declared_function(statement: &aim::Statement, name: &str) -> bool {
        match statement {
            aim::Statement::Declaration(aim::Declaration::Function(function)) => {
                function.name == name
            }
            aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(exported)) => {
                matches!(
                    exported.declaration.as_deref(),
                    Some(aim::Declaration::Function(function)) if function.name == name
                )
            }
            _ => false,
        }
    }

    /// Replace the statement the emitter wrote for `name`, keeping every other byte of the file.
    fn replace(statement: &mut aim::Statement, name: &str, direct: &aim::Statement) -> bool {
        if !declared_function(statement, name) {
            return false;
        }
        if let (
            aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(exported)),
            aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(replacement)),
        ) = (&mut *statement, direct)
        {
            exported.declaration = replacement.declaration.clone();
            return true;
        }
        *statement = direct.clone();
        true
    }

    #[test]
    fn the_builder_function_matches_the_emitter_in_situ() {
        let mut files = 0usize;
        let mut builders = 0usize;
        let mut compared = 0usize;
        let mut refused: Vec<String> = Vec::new();
        let mut mismatched: Vec<String> = Vec::new();
        let mut entries = std::fs::read_dir("fixtures")
            .expect("the fixtures directory")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        entries.sort();
        for dir in entries {
            let Ok(source) = std::fs::read_to_string(dir.join("input.ets")) else {
                continue;
            };
            let Ok(file) = crate::build::lower::ets_component::read_component_file(&source, &[])
            else {
                continue;
            };
            if file.builders.is_empty() {
                continue;
            }
            let Some(text) = expanded(&source) else {
                continue;
            };
            let Some(text_arm) = crate::build::lower::staged_text::lower(&text) else {
                continue;
            };
            let declarations =
                crate::build::lower::ets2aim::payload::declarative_declarations(&source);
            // The table `expand_component_file` hands `emit_builder`: the first component's
            // struct-less `@Styles` declarations (a helper-only file has no component to read
            // one from, and passes none).
            let styles: Vec<crate::build::ets::StyleFn> = file
                .components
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
            files += 1;
            for builder in &file.builders {
                builders += 1;
                let Some(direct) = builder_aim(builder, &file.extends, &styles, &declarations)
                else {
                    refused.push(format!(
                        "{}:{} (no construction)",
                        dir.display(),
                        builder.name
                    ));
                    continue;
                };
                let mut rebuilt = text_arm.clone();
                let replaced = rebuilt
                    .statements
                    .iter_mut()
                    .any(|statement| replace(statement, &builder.name, &direct));
                if !replaced {
                    refused.push(format!(
                        "{}:{} (no emitted statement)",
                        dir.display(),
                        builder.name
                    ));
                    continue;
                }
                compared += 1;
                if abc_of(&text_arm) != abc_of(&rebuilt) {
                    mismatched.push(format!("{}:{}", dir.display(), builder.name));
                }
            }
        }
        println!(
            "AIM-BUILDER files={files} builders={builders} compared={compared} refused={refused:?} mismatched={mismatched:?}"
        );
        assert!(
            mismatched.is_empty(),
            "{} mismatched: {mismatched:?}",
            mismatched.len()
        );
        assert!(refused.is_empty(), "{} refused: {refused:?}", refused.len());
        assert!(compared >= 4, "only {compared} @Builder bodies compared");
    }
}
