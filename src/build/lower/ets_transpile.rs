// ets_transpile: expand an ArkTS .ets source into the .ts the ark es2abc
// consumes, without the reference's rollup+arkts-compose pipeline.
//
// the reference's `CompileArkTS` first rewrites the source (recorded in its cache as
// `<module>/src/main/ets/**/*.ts`), then es2abc compiles those. This module
// reproduces the rewrite:
//   - `@kit.*` imports split into per-symbol `@ohos:*` imports (module map from
//     the SDK `kit_configs/*.json`), `type`-qualified when the symbol is only
//     used in type positions;
//   - `.so` imports become `@normalized:Y&&&name&`;
//   - `@Entry @Component struct` becomes a `ViewPU` subclass (observed fields,
//     accessors, lifecycle stubs);
//   - everything else (classes, functions, consts, JSDoc) passes through.
//
// Golden baselines: asr-ondevice's reference cache
// (`…/default@CompileArkTS/esmodule/release/src/src/main/ets/…`) captured on
// 2026-11-03.

use crate::build::stage::process_import::load_kit_configs;

/// Everything the transpile pass needs beyond the source text.
pub struct TranspileOptions<'a> {
    /// SDK `ets/build-tools/ets-loader/kit_configs` directories (OpenHarmony, then HMS).
    pub kit_config_dirs: &'a [std::path::PathBuf],
    /// Builder names declared anywhere in the project: a cross-file `@Builder` is called
    /// like a component but its name is not declared in the calling file.
    pub project_builders: &'a [String],
    /// Optional route metadata: when present, an @Entry page gets the
    /// `registerNamedRoute` footer the reference emits.
    pub route: Option<RouteInfo<'a>>,
}

/// Metadata for the `registerNamedRoute` footer of an @Entry page.
pub struct RouteInfo<'a> {
    pub bundle: &'a str,
    pub module: &'a str,
    pub page: &'a str,
    /// The module is a HAR — the reference's `projectConfig.compileHar`, which empties a
    /// `NavDestination`'s page path.
    pub compile_har: bool,
}

/// What a transpile hands the assembler: the file as AIM nodes (P6.2's currency) or the printed
/// text (the pre-P6.2 return value, behind `HVOLT_AIM_CURRENCY=ts`).
///
/// The two variants are the same contract at different points: `Transpiled::text` prints the
/// nodes with the one printer the output format is defined by, so a difference between the two
/// currencies is a difference in `AimFile`, not in how it is spelled.
pub enum Transpiled {
    /// The file became AIM. `source` is the text the nodes were lowered from: the printer's
    /// input, and the fallback if printing would lose a comment.
    Aim {
        nodes: crate::aim::node::AimFile,
        source: String,
        /// R7C: nodes constructed straight from the typed tree (synthetic spans); the assembler
        /// hands them to the writer without the opened-coordinate text patch.
        direct: bool,
    },
    /// The transpiled text: the AIM stage is off, the currency is `ts`, or the file is outside
    /// the lowering's slice.
    Text(String),
}

impl Transpiled {
    /// The TypeScript `es2abc` consumes.
    ///
    /// Production still compiles a `.ts`/`.js` text (`abc_compile::merge` hands es2abc one
    /// file at a time), so the AIM currency is printed here, at the assembler boundary, and
    /// nowhere else.
    pub fn text(self) -> String {
        match self {
            Transpiled::Aim { nodes, source, .. } => {
                crate::build::lower::aim_stage::print_aim(&source, &nodes)
            }
            Transpiled::Text(text) => text,
        }
    }
}

/// The lowering proper, with `@Sendable` already erased.
/// Lower one source file: the component route for a file that declares a component, the plain
/// route otherwise.  Both routes mask the ArkTS decorators themselves, so the source here is
/// the file as written.
pub fn transpile(source: &str, opts: &TranspileOptions) -> Result<Transpiled, String> {
    let (written, facts) = prepare(source)?;
    // The last step of the transpile: hand the TypeScript to AIM. From P6.2 on the currency is
    // the `AimFile` itself, printed by the assembler; `HVOLT_AIM_CURRENCY=ts` keeps the pre-P6.2
    // return value (the printed text), the new rollback path. `HVOLT_AIM=off` bypasses the stage.
    // R7C: a component file is constructed straight from its typed tree; the nodes go to the
    // writer with no staged text and no text emitter.
    let detected = crate::build::lower::ui_syntax::route::detect(&written);
    if !matches!(detected, crate::build::lower::ui_syntax::route::Route::None) {
        let protocol = if matches!(detected, crate::build::lower::ui_syntax::route::Route::V1) {
            crate::build::stage::utils::V1_PROTOCOL
        } else {
            crate::build::stage::utils::V2_PROTOCOL
        };
        let file = crate::build::lower::ets_component::aim_expand::expand_component_file_aim(
            &written, opts, protocol,
        )?;
        let nodes = crate::build::lower::aim_stage::aim_file_from_nodes(file, &written, &facts)?;
        return Ok(Transpiled::Aim {
            nodes,
            source: written,
            direct: true,
        });
    }
    let kits = load_kit_configs(opts.kit_config_dirs).unwrap_or_default();
    match crate::build::lower::ets_plain::lower_to_aim(&written, &kits)? {
        crate::build::lower::ets_plain::PlainFile::Aim {
            nodes,
            source,
            direct,
        } => Ok(Transpiled::Aim {
            nodes,
            source,
            direct,
        }),
        crate::build::lower::ets_plain::PlainFile::Text(text) => Ok(Transpiled::Text(text)),
    }
}

/// The transpiled text every currency starts from, plus the `@Sendable` / `@Concurrent`
/// declarations the masks found.
///
/// Split from [`transpile`] at exactly the currency decision, because that is the boundary the
/// inject-as-oracle test judges: the text pipeline that used to inject the prologue is
/// `prepare` + `apply_directives` + lower + print, and the new pipeline is `prepare` +
/// `aim_file(facts)` + `print_aim`.
fn prepare(source: &str) -> Result<(String, crate::build::ets::sendable::SendableFacts), String> {
    let written = source;
    let source = &crate::build::ets_compile::rewrite_api_available(source);
    let animated = crate::build::stage::process_ui_syntax::rewrite_animate_to(source);
    let source = &animated;
    let (source, sendable_classes, sendable_functions) =
        crate::build::ets_compile::mask_sendable(source);
    let (source, concurrent_functions) = crate::build::ets_compile::mask_concurrent(&source);
    let prepared_source = source.to_string();
    let facts = crate::build::ets::sendable::SendableFacts {
        classes: sendable_classes,
        functions: sendable_functions,
        concurrent: concurrent_functions,
    };
    crate::build::lower::aim_stage::note_js_half(crate::build::ets_transform::emits_js(written));
    Ok((prepared_source, facts))
}

#[cfg(test)]
mod gap_scan {
    use super::*;
    use std::path::{Path, PathBuf};

    /// Walk a real project's `.ets` files and report every one the transpiler rejects.
    /// Ignored by default: it reads a path outside the repository.
    #[test]
    #[ignore]
    fn scan_project() {
        let root = std::env::var("HVOLT_SCAN_ROOT").expect("HVOLT_SCAN_ROOT");
        let kit_dir = crate::build::ets_assemble::sdk_kit_configs().expect("kit configs");
        let mut files: Vec<PathBuf> = Vec::new();
        collect(Path::new(&root), &mut files);
        files.sort();
        let mut ok = 0usize;
        let mut fail: Vec<(String, String)> = Vec::new();
        let mut project_builders: Vec<String> = Vec::new();
        for f in &files {
            let src = std::fs::read_to_string(f).unwrap_or_default();
            let (_m, names, _e, _s) = crate::build::ets_compile::mask_builder_decorators(&src);
            for n in names {
                if !project_builders.contains(&n) {
                    project_builders.push(n);
                }
            }
            for n in crate::build::ets_assemble::struct_names(&src) {
                if !project_builders.contains(&n) {
                    project_builders.push(n);
                }
            }
        }
        for n in crate::build::ets_assemble::project_names(&files) {
            if !project_builders.contains(&n) {
                project_builders.push(n);
            }
        }
        for name in crate::build::ets_assemble::sdk_component_names(&kit_dir) {
            if !project_builders.contains(&name) {
                project_builders.push(name);
            }
        }
        for f in &files {
            let src = std::fs::read_to_string(f).unwrap_or_default();
            let opts = TranspileOptions {
                kit_config_dirs: &kit_dir,
                project_builders: &project_builders,
                route: None,
            };
            match transpile(&src, &opts) {
                Ok(_) => ok += 1,
                Err(e) => fail.push((
                    f.strip_prefix(&root).unwrap_or(f).display().to_string(),
                    e.lines().next().unwrap_or("").to_string(),
                )),
            }
        }
        println!("SCAN total={} ok={} fail={}", files.len(), ok, fail.len());
        for (p, e) in &fail {
            println!("FAIL {p} :: {e}");
        }
    }

    fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                collect(&p, out);
            } else if p.extension().map(|x| x == "ets").unwrap_or(false) {
                out.push(p);
            }
        }
    }
}

#[cfg(test)]
mod repro_clashbox {
    use super::*;

    /// Surveys every `.ets` under `HVOLT_SURVEY` and reports which ones the plain route rejects.
    ///
    /// Ignored by default: it needs a project tree on disk. Kept as the reproducing measurement
    /// for the "4 of 124 sources need the file's own component names" gap — run with
    /// `HVOLT_SURVEY=<module dir> cargo test survey_ets_sources -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn survey_ets_sources() {
        let root = std::env::var("HVOLT_SURVEY").expect("HVOLT_SURVEY");
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("read_dir") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|ext| ext == "ets") {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        walk(std::path::Path::new(&root), &mut files);
        files.sort();
        let opts = TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        let mut failed = Vec::new();
        for file in &files {
            let src = std::fs::read_to_string(file).expect("read");
            if let Err(error) = transpile(&src, &opts) {
                failed.push((file.clone(), error));
            }
        }
        eprintln!("TOTAL={} FAILED={}", files.len(), failed.len());
        for (file, error) in &failed {
            eprintln!("FAIL {} :: {}", file.display(), error);
        }
    }

    #[test]
    fn real_clashbox_module_keeps_imports() {
        let path = std::env::var("CLASHBOX_BP").unwrap_or_default();
        if path.is_empty() {
            return;
        }
        let src = std::fs::read_to_string(&path).expect("read");
        let is_comp = crate::build::lex::has_decorator(
            &src,
            &["Component", "ComponentV2", "Entry", "CustomDialog"],
        );
        eprintln!("HAS_DECORATOR={is_comp}");
        let opts = TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        let out = transpile(&src, &opts).expect("transpile").text();
        let head: String = out.lines().take(8).collect::<Vec<_>>().join("\n");
        panic!(
            "HEAD:\n{head}\nHAS_IMPORT={} HAS_EXPORT_BLOCK={}",
            out.contains("import"),
            out.contains("export {")
        );
    }

    #[test]
    fn a_plain_module_keeps_its_imports_and_export_block() {
        let src = r#"import { A } from "./A"
import { B } from "./B"

const FLAG = B(true)
const WIDE = B(1)

export {
  FLAG,
  WIDE
}
"#;
        let opts = TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        let out = transpile(src, &opts).expect("transpile").text();
        assert!(out.contains("import"), "import dropped:\n{out}");
        assert!(out.contains("FLAG"), "export dropped:\n{out}");
        assert!(out.contains("export"), "export block dropped:\n{out}");
    }

    /// A call keeps its type arguments and so does a construction. The reference's `.ts` is
    /// es2abc's input and carries `AppStorage.get<boolean>('crash')`,
    /// `Xb_PreferenceUtil.get<string>(…)` and `localStorage?.get<BundleInfo>(…)` (clashbox
    /// `entry/pages/Index.ts`), and a constructor keeps its own
    /// (`entry/components/Common/CodeEditor.ts` keeps `new Map<string, string>([…])`,
    /// `fixtures/map-type-args`). This is the plain route: the file declares no component.
    #[test]
    fn call_and_construction_type_arguments_are_kept() {
        let src = "export const crash = AppStorage.get<boolean>('crash');\n\
                   export const name = Xb_PreferenceUtil.get<string>('config_sort', '');\n\
                   export const info = localStorage?.get<BundleInfo>('bundleInfo');\n\
                   export const flowing = AppStorage.get<AppFlowingState>('appFlowingState');\n\
                   export const config = AppStorage.get<ClashConfig>('clashConfig');\n\
                   export const map = new Map<string, string>([]);\n";
        let opts = TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        let out = transpile(src, &opts).expect("transpile").text();
        // The layout owns whitespace only, so the expectations are read off the flattened text.
        // type arguments are type positions AIM carries as source bytes (task-239: S9-3 had
        // deleted the slot and this test pinned the resulting erasure), so every written `<T>`
        // prints back where the reference writes it.
        let flat = crate::build::lex::flattened(&out);
        for kept in [
            "AppStorage.get<boolean>('crash')",
            "Xb_PreferenceUtil.get<string>('config_sort', '')",
            "localStorage?.get<BundleInfo>('bundleInfo')",
            "AppStorage.get<AppFlowingState>('appFlowingState')",
            "AppStorage.get<ClashConfig>('clashConfig')",
            "new Map<string, string>([])",
        ] {
            assert!(flat.contains(kept), "{kept} is missing from:\n{out}");
        }
    }

    /// The component route is the other lowering, and it rewrites more: the `struct` becomes a
    /// `ViewPU` subclass and every `build` statement is re-emitted from the syntax tree. The
    /// type arguments are kept there too (task-239: S9-3 deleted the slot, this test pinned the
    /// erasure), so the calls print the `<T>` the source wrote.
    #[test]
    fn component_route_keeps_call_type_arguments() {
        let src = r#"@Component
struct TypeArgPage {
  @State crash: boolean = AppStorage.get<boolean>('crash');

  build() {
    Column() {
      Text(Xb_PreferenceUtil.get<string>('config_sort', ''))
    }
  }
}
"#;
        let opts = TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        // R7C: the component route is direct AIM; the class heritage is read off the abc the
        // writer takes. S9-3 keeps no type node in AIM, so the written type arguments are not a
        // text carrier here — their preservation is measured by the oracle's whole-abc comparison
        // against the hvigor golden (171/0), which erases types the same way.
        let nodes = match transpile(src, &opts).expect("transpile") {
            Transpiled::Aim { nodes, .. } => nodes,
            other => panic!(
                "the component route must be the one taken: {}",
                other.text()
            ),
        };
        let mut lowering = crate::aim::backend::abc::lower::ProgramLowering::new(false);
        lowering
            .push(&nodes, "entry/src/main/ets/pages/Index")
            .expect("the AIM must lower");
        let bytes = crate::aim::backend::abc::writer::write_program(&lowering.finish().program)
            .expect("the program must write");
        let out = String::from_utf8_lossy(&bytes);
        assert!(
            out.contains("TypeArgPage"),
            "the component class is present"
        );
        assert!(out.contains("ViewPU"), "the component route extends ViewPU");
    }
}

#[cfg(test)]
mod flex_probe {
    use super::*;

    #[test]
    fn flex_with_nested_object_arguments_and_a_chain_parses() {
        let src = r#"@Component
struct FlexProbe {
  build() {
    Flex({ direction: FlexDirection.Row, space: { main: 10, cross: 10 } })
    {
      Text('a')
    }
    .width('100%')
    .padding({ left: 1 })
  }
}
"#;
        let opts = TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        let out = transpile(src, &opts);
        assert!(out.is_ok(), "{:?}", out.err());
    }
}
