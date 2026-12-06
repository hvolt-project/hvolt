//! The plain lowering: a file that declares no component.
//!
//! A plain `.ets`/`.ts` file still carries ArkUI-only syntax — `@Builder` functions whose bodies
//! hold component child blocks, `@Styles`/`@Extend` chains, `struct` declarations — so it is
//! masked, preprocessed and parsed exactly like a component file. What differs is only what the
//! transform does with the result: nothing is generated, every statement is carried over and
//! each `import` is rewritten from its node.
//!
//! This module is the plain counterpart of [`crate::build::lower::ets_component`]; both end in
//! [`crate::build::lower::ets_output`], which is the only place the output is laid out.

use std::collections::BTreeMap;

use crate::aim::node::AimFile;
use crate::build::ets::sendable::SendableFacts;
use crate::build::stage::process_import::{emit_import, KitEntry, ValueArm};

/// Lower one plain module to the TypeScript that `es2abc` compiles.
///
/// The file is emitted statement by statement in source order. An import is rewritten from its
/// node — the request it names, and the bindings the file actually reads — instead of being
/// rewritten as text after printing; every other statement is carried over unchanged.
///
/// A source the parser rejects is an error rather than a fallback: a second, text-based path
/// would produce a file the compiler cannot fully describe, and the failure would surface as a
/// missing symbol at run time instead of here.
pub(crate) fn lower(
    src: &str,
    kits: &BTreeMap<String, BTreeMap<String, KitEntry>>,
) -> Result<String, String> {
    // The text carries no directive prologue: the `@Sendable` / `@Concurrent` facts travel as
    // `DirectiveFlags` and the AIM print writes them (see [`lower_to_aim`]). The transpile chain
    // masks the source itself and carries the facts, so it asks for the text alone here.
    prepare(src, kits).map(|(opened, _)| opened)
}

/// What the plain route hands its caller: the lowered file as AIM nodes, or the text the
/// pre-P6.2 pipeline produced.
pub(crate) enum PlainFile {
    /// The file became AIM. `source` is the text the nodes were lowered from: the printer's
    /// input, and the fallback if printing would lose a comment.
    Aim { nodes: AimFile, source: String },
    /// The lowered text: the AIM stage is off, the currency is `ts`, or the file is outside the
    /// lowering's slice.
    Text(String),
}

impl PlainFile {
    /// The TypeScript `es2abc` consumes.
    pub(crate) fn text(self) -> String {
        match self {
            PlainFile::Aim { nodes, source } => {
                crate::build::lower::aim_stage::print_aim(&source, &nodes)
            }
            PlainFile::Text(text) => text,
        }
    }
}

/// Lower one plain module to the AIM currency, with its `@Sendable` / `@Concurrent` declarations
/// recorded as `DirectiveFlags`.
///
/// The directive prologue is written where `es2abc` reads it: `aim_stage::print_aim` rebuilds
/// `"use sendable"` / `"use concurrent"` from the flags, so this route never injects the directive
/// as text. `HVOLT_AIM=off` and `HVOLT_AIM_CURRENCY=ts` keep the old text writer
/// (`sendable::apply_directives`) as the rollback path, exactly as the transpile route does.
///
/// A file the masks found no directive in keeps the text it already had. The printer is not
/// byte-identical to what this route preserves statement by statement: it normalises indentation,
/// quotes and semicolons, so printing a file with no `DirectiveFlags` to rebuild would change the
/// product for no directive (`fixtures/plain-ts-shorthand`, `fixtures/common-vpn-service`,
/// measured 2026-12-03). The AIM currency is therefore entered exactly where there is a prologue
/// to write, and the text is returned untouched everywhere else.
pub(crate) fn lower_to_aim(
    src: &str,
    kits: &BTreeMap<String, BTreeMap<String, KitEntry>>,
) -> Result<PlainFile, String> {
    let (opened, facts) = prepare(src, kits)?;
    // The AIM currency is entered for **every** plain module, with or without a directive
    // prologue to rebuild. That used to be gated on `facts.is_empty()` because printing a file
    // there was a normalisation (`plain-ts-shorthand`, `common-vpn-service`, measured
    // 2026-12-03); the printer is retired (D11-4: `print_aim` releases the passes' edits into the
    // text it was given and prints nothing), so the reason is gone and the gate was keeping the
    // pass chain -- P3's values, P4's `const enum` literals and P5's JavaScript half -- out of
    // every plain `.ts` module. `fixtures/probe-tsnocheck-ts`'s `helper.ts` is exactly that file
    // shape (`D11-4-JS-HALF.md` §1.3/§5).
    Ok(if crate::build::lower::aim_stage::wants_aim() {
        match crate::build::lower::aim_stage::aim_file(&opened, &facts) {
            Ok(nodes) => PlainFile::Aim {
                nodes,
                source: opened,
            },
            // The text is always good enough to compile, and the reason is named on stderr. The
            // AIM print would have written the prologue, so this path keeps the text writer.
            Err(reason) => {
                eprintln!("AIM: kept the lowered text ({reason})");
                PlainFile::Text(crate::build::ets::sendable::apply_directives(
                    &opened, &facts,
                ))
            }
        }
    } else {
        PlainFile::Text(crate::build::lower::aim_stage::through_aim(opened, &facts))
    })
}

fn prepare(
    src: &str,
    kits: &BTreeMap<String, BTreeMap<String, KitEntry>>,
) -> Result<(String, SendableFacts), String> {
    prepare_with_arm(src, kits, ValueArm::of_build())
}

/// [`prepare`] with the reader named: the default build passes `Oxc`, the `syntax` build
/// `Typed`, and the C1 parity gate passes both over one source snapshot and compares the files
/// they emit (import binding subset and `import` / `import type` lines included, byte for byte).
fn prepare_with_arm(
    src: &str,
    kits: &BTreeMap<String, BTreeMap<String, KitEntry>>,
    arm: ValueArm,
) -> Result<(String, SendableFacts), String> {
    // Keep the file as written: `settle_system_imports` later needs the original to see what
    // the lowering erased (a decorator's import, for one).
    let written = src;
    // A file that declares a top-level `@Builder function` carries view code the plain printing
    // would copy out untouched: the body is a component block, and the reference expands it into
    // the view stack whether or not the file also declares a struct (`PipManager.ets`,
    // `Popup.ets`, `Xb_Menu.ets`). The marker is the declaration itself, never the file name.
    if let Some(expanded) = crate::build::lower::ets_component::expand_helpers_only(src, kits)? {
        // This exit is text: it skips the AIM chain at the end of this function, so the enum
        // passes (P3/P4/P5) cannot run on it. All this exit owes the chain is the per-file fact
        // the next lowering reads, and it has to be published even when the answer is `false`,
        // because the flag is a thread-local shared by every file this thread lowers.
        crate::build::lower::aim_stage::note_js_half(crate::build::ets_transform::emits_js(
            written,
        ));
        return Ok((expanded, SendableFacts::default()));
    }
    let src = &crate::build::ets_compile::rewrite_api_available(src);
    let animated = crate::build::stage::process_ui_syntax::rewrite_animate_to(src);
    let src = &animated;
    // `@Sendable` has no TypeScript spelling: blank it before the parse, put it back as the
    // `"use sendable"` directive afterwards.
    let (src, sendable_classes, sendable_functions) = crate::build::ets_compile::mask_sendable(src);
    // `@Concurrent` takes the same round trip: it cannot reach the parser as a decorator, and the
    // `"use concurrent"` directive is what marks the function for the task pool.
    let (src, concurrent_functions) = crate::build::ets_compile::mask_concurrent(&src);
    let masked_file = crate::build::ets::mask::mask_builder_decorators(&src);
    let masked = masked_file.source;
    let mut names = masked_file.builders;
    for name in crate::build::ets::children::imported_names(&masked) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    for name in crate::build::ets_compile::builtin_component_names() {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    let prepared = crate::build::ets_compile::rewrite_builders(
        &crate::build::ets_compile::preprocess(&masked),
        &names,
    );
    let allocator = oxc_allocator::Allocator::default();
    let ret = oxc_parser::Parser::new(&allocator, &prepared, oxc_span::SourceType::ts()).parse();
    if ret.panicked || !ret.errors.is_empty() {
        let first = ret
            .errors
            .first()
            .map(|e| format!("{e:?}"))
            .unwrap_or_else(|| "parser panicked".to_string());
        return Err(format!("plain source does not parse: {first}"));
    }
    let mut items: Vec<String> = Vec::new();
    let value_used = arm.names(&prepared, &ret.program);
    for directive in &ret.program.directives {
        items.push(directive.span.source_text(&prepared).to_string());
    }
    for statement in &ret.program.body {
        let span = oxc_span::GetSpan::span(statement);
        // A decorated class starts at its first decorator, not where the statement does: oxc
        // anchors `export class` at the keyword, so slicing from the statement span drops
        // `@Observed`/`@ObservedV2` (and the doc comment the decorator sits under). The
        // component route reads its classes the same way (`class_decorator_start`).
        let start = match statement {
            oxc_ast::ast::Statement::ClassDeclaration(class) => {
                crate::build::stage::utils::class_decorator_start(class, span.start as usize)
            }
            // `export class X` parses as an export wrapper around the declaration, and the
            // wrapper's span starts at `export`; the decorator sits on the class inside it.
            oxc_ast::ast::Statement::ExportNamedDeclaration(export) => match &export.declaration {
                Some(oxc_ast::ast::Declaration::ClassDeclaration(class)) => {
                    crate::build::stage::utils::class_decorator_start(class, span.start as usize)
                }
                _ => span.start as usize,
            },
            _ => span.start as usize,
        };
        // A re-export (`export { X } from '…'`) is printed bare: the reference drops a comment
        // written above it, while a `function` / `const` / `class` keeps its own
        // (`fixtures/barrel-comment`).
        let re_export = matches!(
            statement,
            oxc_ast::ast::Statement::ExportNamedDeclaration(export)
                if export.declaration.is_none() && export.source.is_some()
        );
        let text = if re_export {
            span.source_text(&prepared).to_string()
        } else {
            // A statement that carries a comment keeps its own spelling, so it also keeps the
            // source's indent unit — move it to the printer's four spaces, the way the
            // component route does (`fixtures/indent-unit`, `PLAIN_BLOCK`).
            crate::build::stage::utils::reindent_to_printer(
                crate::build::lower::ets_output::with_leading_comments(
                    &prepared,
                    start,
                    span.end as usize,
                ),
            )
        };
        if matches!(statement, oxc_ast::ast::Statement::ImportDeclaration(_)) {
            items.extend(emit_import(&text, &value_used, kits));
        } else {
            items.push(text);
        }
    }
    let lowered = crate::build::lower::ets_output::print_statements(&items);
    // `@Sendable` has two halves and both are facts now: the optional-member type rewrite and
    // the directive prologue are written by the AIM printer from `PropertyDefinition::optional`
    // and `DirectiveFlags`, so neither runs here.
    // The `@kit.*` lines this pass expanded are settled here, where the file's own readings
    // are known: an unread symbol is erased and a type-only one stays `import type`, so
    // neither reaches the module's request array. Module-relative requests are left as
    // written for the assembly pass, which owns their urls.
    // `ESObject` is ArkTS's dynamic type and is printed `any` by the reference compiler
    // (`process_ui_syntax.js`): a source-shape fix, since es2abc erases type annotations
    // (measured: the rewrite does not move the bytecode of `EntryAbility`).
    let settled = crate::build::ets_transform::settle_system_imports(&lowered, written);
    // P3 (`aim::pass::enum_members`) owns the members' values, P4 (`aim::pass::const_enum`) the
    // `const enum` uses and P5 (`aim::pass::js_half_emit`) the JavaScript half; all three are AIM
    // passes and the printer releases P3/P4 into the text (`aim_stage::settled_text`). P5 needs
    // no release — the back end reads its AIM — so all this tail owes the chain is the per-file
    // half fact (see `ets_transpile`).
    crate::build::lower::aim_stage::note_js_half(crate::build::ets_transform::emits_js(written));
    let opened = crate::build::ets_transform::es_object_to_any(&settled);
    Ok((
        opened,
        SendableFacts {
            classes: sendable_classes,
            functions: sendable_functions,
            concurrent: concurrent_functions,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kit_map() -> BTreeMap<String, BTreeMap<String, KitEntry>> {
        let mut ability = BTreeMap::new();
        ability.insert(
            "UIAbility".to_string(),
            (
                "@ohos:app.ability.UIAbility".to_string(),
                "default".to_string(),
            ),
        );
        let mut kits = BTreeMap::new();
        kits.insert("@kit.AbilityKit".to_string(), ability);
        kits
    }

    /// A kit import is rewritten to its request; a binding the file only names in a type
    /// position is dropped instead, and the rest of the file is carried over.
    #[test]
    fn a_kit_import_becomes_its_request() {
        let src = "import { UIAbility } from '@kit.AbilityKit';\nclass A extends UIAbility {}\nconst x = 1;\n";
        let out = lower(src, &kit_map()).expect("lower");
        assert!(out.contains("@ohos:app.ability.UIAbility"), "{out}");
        assert!(out.contains("const x = 1;"), "{out}");
        assert!(!out.contains("@kit."), "{out}");
    }

    /// A `.so` import and an ordinary statement pass through unchanged.
    #[test]
    fn a_so_import_and_a_plain_statement_pass_through() {
        let src = "import { feed } from 'libasr.so';\nlet y = 2;\n";
        let out = lower(src, &kit_map()).expect("lower");
        assert!(out.contains("libasr.so"), "{out}");
        assert!(out.contains("let y = 2;"), "{out}");
    }

    /// A decorated exported class keeps its decorator and its doc comment: the statement span
    /// starts at `export`, so the slice has to start at the decorator
    /// (`entry/common/datasources/ConnectData.ets` in clashbox).
    #[test]
    fn a_decorated_exported_class_keeps_its_decorator() {
        let src = "import { Base } from './Base';\n\n/**\n * 连接数据源\n */\n@Observed\nexport class Items extends Base {\n  private xs: string[] = []\n}\n";
        let out = lower(src, &kit_map()).expect("lower");
        assert!(out.contains("@Observed"), "{out}");
        assert!(out.contains("连接数据源"), "{out}");
        assert!(out.contains("export class Items"), "{out}");
    }

    /// The same for `@ObservedV2`, and an undecorated class is untouched.
    #[test]
    fn an_undecorated_class_is_untouched() {
        let src = "@ObservedV2\nexport class A {}\nexport class B {}\n";
        let out = lower(src, &kit_map()).expect("lower");
        assert!(out.contains("@ObservedV2"), "{out}");
        assert!(out.contains("export class B"), "{out}");
        assert_eq!(out.matches("class B").count(), 1, "{out}");
    }

    /// A plain module (no component) that writes `@Sendable` / `@Concurrent`: the directives are
    /// `DirectiveFlags` facts and the AIM print is what writes the prologue. The text-only route
    /// carries no directive, so nothing but the printer can have produced these lines.
    #[test]
    fn the_aim_currency_writes_the_directives_of_a_plain_module() {
        let src = "@Sendable\nclass Box {\n  value?: number;\n}\n\n@Concurrent\nfunction task(n: number): number {\n  return n;\n}\n";
        let text = lower(src, &kit_map()).expect("text");
        assert!(!text.contains("use sendable"), "{text}");
        assert!(!text.contains("use concurrent"), "{text}");
        let printed = lower_to_aim(src, &kit_map()).expect("aim").text();
        // The printer picks the quote for a directive (`print_directive`); it writes the
        // single-quoted spelling the rest of its output uses.
        assert!(printed.contains("use sendable"), "{printed}");
        assert!(printed.contains("use concurrent"), "{printed}");
        // The optional-member half of `@Sendable` is still a text pass, and the class with no
        // constructor gets the one `addConstructorForSendableClass` synthesizes.
        assert!(
            printed.contains("value: number | undefined = undefined"),
            "{printed}"
        );
        assert!(printed.contains("constructor()"), "{printed}");
    }

    /// A source the parser cannot accept is reported, not silently degraded to a text rewrite.
    #[test]
    fn an_unparsable_source_is_an_error() {
        let err = lower("const x = ;\n", &kit_map()).expect_err("refused");
        assert!(err.contains("does not parse"), "{err}");
    }

    /// C1 双臂对拍：`syntax` 构建的 typed 臂（`names::value_used_names`）与默认臂（`oxc`
    /// program 上的旧 `Visit`）在同一源码快照、同一份 kit 表上给出逐文件相同的 import/type
    /// 发射。
    ///
    /// 判据是 **import 绑定子集与发射文本**，不是裸名集：两臂只要在某个 import 绑定上不同，
    /// 该绑定的 `import` / `import type` 关键字就会变，`prepare` 的输出因此不同。没有
    /// `@kit.` 语句的文件里 `value_used` 不参与发射（`emit_import` 的 `Plain` / `So` 分支
    /// 不读它），这些文件单独计数、不计入比较。typed 臂拒读（`SyntaxTree::parse` 失败或
    /// 恢复区非空）时生产入口回落 `oxc` 臂；本门禁用 `take_typed_refusals` 把拒读单独计数，
    /// 不把 `None` 当作“无差异”。
    #[cfg(feature = "syntax")]
    #[test]
    fn the_typed_value_used_emits_the_same_imports_as_the_oxc_arm_per_file() {
        use std::path::{Path, PathBuf};

        fn corpus(extension: &str) -> Vec<PathBuf> {
            fn walk(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
                let Ok(entries) = std::fs::read_dir(dir) else {
                    return;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    // `symlink_metadata`, not `is_dir()`: `fixtures/configuration-page/project`
                    // holds a link that points at itself.
                    let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                        continue;
                    };
                    if metadata.is_dir() {
                        walk(&path, extension, out);
                    } else if metadata.is_file()
                        && path.extension().and_then(|found| found.to_str()) == Some(extension)
                    {
                        out.push(path);
                    }
                }
            }
            let mut out = Vec::new();
            walk(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures"),
                extension,
                &mut out,
            );
            out.sort();
            out
        }

        /// Every symbol an `import … from '@kit.X'` statement of `source` names, mapped to a
        /// synthetic `(request, binding)` entry. The table is identical for both arms, so only a
        /// `value_used` disagreement can make the two emissions differ.
        fn synthetic_kits(source: &str) -> BTreeMap<String, BTreeMap<String, KitEntry>> {
            let tokens = crate::build::lex::tokenize(source);
            let mut kits: BTreeMap<String, BTreeMap<String, KitEntry>> = BTreeMap::new();
            for (index, token) in tokens.iter().enumerate() {
                if token.kind != crate::build::lex::Kind::Str {
                    continue;
                }
                let request = token.text.trim_matches(|c| c == '\'' || c == '"');
                let Some(kit) = request.strip_prefix("@kit.") else {
                    continue;
                };
                let kit = format!("@kit.{kit}");
                let Some(from) = tokens[..index]
                    .iter()
                    .rposition(|t| t.kind == crate::build::lex::Kind::Ident && t.text == "from")
                else {
                    continue;
                };
                let Some(import) = tokens[..from]
                    .iter()
                    .rposition(|t| t.kind == crate::build::lex::Kind::Ident && t.text == "import")
                else {
                    continue;
                };
                let spec = &source[tokens[import].end..tokens[from].start];
                let spec =
                    crate::build::stage::process_import::strip_leading_type(spec).unwrap_or(spec);
                let braced = spec.trim_start().starts_with('{');
                let entry = kits.entry(kit).or_default();
                for binding in crate::build::stage::process_import::split_bindings(spec) {
                    entry.insert(
                        binding.symbol.clone(),
                        (
                            format!("@ohos:synthetic.{}", binding.symbol),
                            if braced {
                                binding.symbol
                            } else {
                                "default".to_string()
                            },
                        ),
                    );
                }
            }
            kits
        }

        let mut files = corpus("ets");
        files.extend(corpus("ts"));
        let mut compared = 0usize;
        let mut without_kit = 0usize;
        let mut both_refused = 0usize;
        let mut typed_parse_failures = 0usize;
        let mut typed_recovered = 0usize;
        let mut differences: Vec<String> = Vec::new();
        for path in &files {
            let Ok(source) = std::fs::read_to_string(path) else {
                continue;
            };
            if !source.contains("@kit.") {
                without_kit += 1;
                continue;
            }
            let kits = synthetic_kits(&source);
            crate::build::stage::process_import::take_typed_refusals();
            let typed = prepare_with_arm(&source, &kits, ValueArm::Typed);
            let refused = crate::build::stage::process_import::take_typed_refusals();
            typed_parse_failures += refused.0;
            typed_recovered += refused.1;
            let oxc = prepare_with_arm(&source, &kits, ValueArm::Oxc);
            match (typed, oxc) {
                (Ok(typed), Ok(oxc)) => {
                    compared += 1;
                    if typed.0 != oxc.0 {
                        differences.push(path.display().to_string());
                    }
                }
                (Err(_), Err(_)) => both_refused += 1,
                (typed, oxc) => differences.push(format!(
                    "{}: typed={} oxc={}",
                    path.display(),
                    typed.as_ref().err().map(String::as_str).unwrap_or("ok"),
                    oxc.as_ref().err().map(String::as_str).unwrap_or("ok")
                )),
            }
        }
        println!(
            "C1-IMPORT files={} compared={} no-kit-imports={} both-arms-refused={} \
             typed-parse-failures={} typed-recovered={} differing={}",
            files.len(),
            compared,
            without_kit,
            both_refused,
            typed_parse_failures,
            typed_recovered,
            differences.len()
        );
        for path in &differences {
            println!("  C1-IMPORT-DIFF {path}");
        }
        assert_eq!(
            typed_parse_failures + typed_recovered,
            0,
            "the typed arm refused a text: parse failures {typed_parse_failures}, recovery regions {typed_recovered}"
        );
        assert!(
            differences.is_empty(),
            "the two arms emit different files: {differences:?}"
        );
    }
}
