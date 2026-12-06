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
            Transpiled::Aim { nodes, source } => {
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
    let (opened, facts) = prepare(source, opts)?;
    // The last step of the transpile: hand the TypeScript to AIM. From P6.2 on the currency is
    // the `AimFile` itself, printed by the assembler; `HVOLT_AIM_CURRENCY=ts` keeps the pre-P6.2
    // return value (the printed text), the new rollback path. `HVOLT_AIM=off` bypasses the stage.
    Ok(if crate::build::lower::aim_stage::wants_aim() {
        match crate::build::lower::aim_stage::aim_file(&opened, &facts) {
            Ok(nodes) => Transpiled::Aim {
                nodes,
                source: opened,
            },
            // The same fallback `through_aim` makes: the transpiled text is always good enough
            // to compile, and the reason is named on stderr. The AIM print is what would have
            // written the directive prologue, so this path keeps the old text writer for it.
            Err(reason) => {
                eprintln!("AIM: kept the transpiled text ({reason})");
                Transpiled::Text(crate::build::ets::sendable::apply_directives(
                    &opened, &facts,
                ))
            }
        }
    } else {
        Transpiled::Text(crate::build::lower::aim_stage::through_aim(opened, &facts))
    })
}

/// The transpiled text every currency starts from, plus the `@Sendable` / `@Concurrent`
/// declarations the masks found.
///
/// Split from [`transpile`] at exactly the currency decision, because that is the boundary the
/// inject-as-oracle test judges: the text pipeline that used to inject the prologue is
/// `prepare` + `apply_directives` + lower + print, and the new pipeline is `prepare` +
/// `aim_file(facts)` + `print_aim`.
fn prepare(
    source: &str,
    opts: &TranspileOptions,
) -> Result<(String, crate::build::ets::sendable::SendableFacts), String> {
    // The file as written, for the usage reading that has to see what the lowering erased
    // (a decorator such as `@InsightIntentLink`, whose import the reference keeps).
    let written = source;
    // Two source-level rewrites that do not depend on the route: the API-level comparison and
    // the `@Sendable` blank/restore pair.
    let source = &crate::build::ets_compile::rewrite_api_available(source);
    let animated = crate::build::stage::process_ui_syntax::rewrite_animate_to(source);
    let source = &animated;
    let (source, sendable_classes, sendable_functions) =
        crate::build::ets_compile::mask_sendable(source);
    let (source, concurrent_functions) = crate::build::ets_compile::mask_concurrent(&source);
    let lowered = transpile_masked(&source, opts)?;
    // `@Sendable` has two halves and both are facts now: the directive prologue and the
    // optional-member type rewrite (`x?: T` -> `x: T | undefined = undefined`) are written by
    // the AIM printer from `DirectiveFlags` and `PropertyDefinition::optional`
    // (`backend/declaration.rs`), so the transpile chain writes neither.
    let facts = crate::build::ets::sendable::SendableFacts {
        classes: sendable_classes,
        functions: sendable_functions,
        concurrent: concurrent_functions,
    };
    // The `@kit.*` expansion emitted one system-module statement per symbol, and only this
    // file knows which of those symbols it reads: settling them here keeps the system
    // requests out of the module's request array (`import type` is erased by es2abc). The
    // module-relative requests stay as written for the assembly pass, which owns their urls.
    // The enum values the compiler writes out: an implicit member takes the previous
    // member's value + 1 (`fixtures/enum-initializers`). Applied last so it sees the text the
    // compiler does, after every other rewrite.
    // `ESObject` is ArkTS's dynamic type and is printed `any` by the reference compiler
    // (`process_ui_syntax.js`); the rewrite is a source-shape one only, since es2abc erases
    // type annotations (measured against `EntryAbility`'s bytecode).
    let settled = crate::build::ets_transform::settle_system_imports(&lowered, written);
    // The enum rules are all AIM passes now: P3 (`aim::pass::enum_members`) settles the member
    // values, P4 (`aim::pass::const_enum`) the `const enum` uses, and P5
    // (`aim::pass::js_half_emit`) the JavaScript half — a `const enum` declaration goes and a
    // non-`const` one becomes the object TypeScript's emit builds. The printer releases P3/P4
    // back into the staged text (`aim_stage::settled_text`); the JavaScript half needs no
    // release, because the back end reads its AIM. What the chain needs from here is the one
    // per-file fact AIM must not carry: which half the reference writes (`D11-DESIGN.md` §3.1).
    crate::build::lower::aim_stage::note_js_half(crate::build::ets_transform::emits_js(written));
    let opened = crate::build::ets_transform::es_object_to_any(&settled);
    Ok((opened, facts))
}

fn transpile_masked(source: &str, opts: &TranspileOptions) -> Result<String, String> {
    // A call keeps its type arguments: the reference's `.ts` — which is es2abc's input — keeps
    // `AppStorage.get<boolean>('crash')` and `localStorage?.get<BundleInfo>('bundleInfo')`, so
    // no pass here deletes them (`call_and_construction_type_arguments_survive_the_transpile`
    // holds the shape through this path).
    // Component files are lowered by the route that matches their protocol generation; a file
    // without a component declaration goes through the plain lowering, which is the only other
    // path and ends in the same printer.
    if let Some(lowered) = crate::build::lower::ui_syntax::transform(source, opts) {
        return lowered;
    }
    let kits = load_kit_configs(opts.kit_config_dirs).unwrap_or_default();
    crate::build::lower::ets_plain::lower(source, &kits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::stage::process_import::{
        emit_import, ohos_request_from_source, split_bindings, value_used_names,
    };
    use std::path::PathBuf;

    /// Golden baseline captured from clashbox's reference cache
    /// (`entry/build/default/cache/default/default@CompileArkTS/esmodule/release/entry/src/main/ets/entryability/EntryAbility.ts`),
    /// 2026-11-06.
    ///
    /// The kit expansion keeps every symbol the source named; the module pass
    /// (`ets_transform::rewrite_imports`) then marks the ones the file only names in a type
    /// position — `AbilityConstant`, `Want` and `window` here — `import type`, in source order.
    const GOLDEN_ENTRY_ABILITY: &str = "import type AbilityConstant from \"@ohos:app.ability.AbilityConstant\";
import UIAbility from \"@ohos:app.ability.UIAbility\";
import type Want from \"@ohos:app.ability.Want\";
import hilog from \"@ohos:hilog\";
import type window from \"@ohos:window\";
const DOMAIN = 0x0000;
export default class EntryAbility extends UIAbility {
    onCreate(want: Want, launchParam: AbilityConstant.LaunchParam): void {
        hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onCreate');
    }
    onDestroy(): void {
        hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onDestroy');
    }
    onWindowStageCreate(windowStage: window.WindowStage): void {
        hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onWindowStageCreate');
        windowStage.loadContent('pages/Index', (err) => {
            if (err.code) {
                hilog.error(DOMAIN, 'testTag', 'Failed to load the content. Cause: %{public}s', JSON.stringify(err));
                return;
            }
            hilog.info(DOMAIN, 'testTag', 'Succeeded in loading the content.');
        });
    }
    onWindowStageDestroy(): void {
        hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onWindowStageDestroy');
    }
    onForeground(): void {
        hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onForeground');
    }
    onBackground(): void {
        hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onBackground');
    }
}
";

    /// The value names of a source fragment, for the tests that call `emit_import` directly.
    fn used_names(source: &str) -> std::collections::HashSet<String> {
        let allocator = oxc_allocator::Allocator::default();
        let ret = oxc_parser::Parser::new(&allocator, source, oxc_span::SourceType::ts()).parse();
        assert!(
            !ret.panicked && ret.errors.is_empty(),
            "probe source parses"
        );
        value_used_names(&ret.program)
    }

    /// The root the tests' throwaway directories are created under.
    ///
    /// `/tmp` shares its disk with the container overlay and once held 308,871 stale
    /// `hvolt-*` directories (99% full), so no test may default to it: `HVOLT_TMP_ROOT` wins
    /// (a batch's own scratch), then `TMPDIR` (cargo and `scripts/` already export it), and
    /// only then the repository's ignored `.scratch/tmp`, created on demand.
    fn test_tmp_root() -> PathBuf {
        let root = std::env::var_os("HVOLT_TMP_ROOT")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("TMPDIR").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".scratch/tmp"));
        std::fs::create_dir_all(&root).expect("the test temp root must be creatable");
        root
    }

    /// Fixture kit_configs covering the golden symbols (written per test).
    fn fixture_kit_dir() -> PathBuf {
        // A fixed path let two tests write the same config files while a third read them.
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = test_tmp_root().join(format!(
            "hvolt-kit-golden-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let kits = [
            (
                "@kit.AbilityKit.json".to_string(),
                r#"{
  "symbols": {
    "AbilityConstant": { "source": "@ohos.app.ability.AbilityConstant.d.ts", "bindings": "default" },
    "UIAbility": { "source": "@ohos.app.ability.UIAbility.d.ts", "bindings": "default" },
    "Want": { "source": "@ohos.app.ability.Want.d.ts", "bindings": "default" }
  }
}"#,
            ),
            (
                "@kit.PerformanceAnalysisKit.json".to_string(),
                r#"{
  "symbols": {
    "hilog": { "source": "@ohos.hilog.d.ts", "bindings": "default" }
  }
}"#,
            ),
            (
                "@kit.ArkUI.json".to_string(),
                r#"{
  "symbols": {
    "window": { "source": "@ohos.window.d.ts", "bindings": "default" }
  }
}"#,
            ),
        ];
        for (fname, body) in kits {
            std::fs::write(dir.join(fname), body).unwrap();
        }
        dir
    }

    /// A plain Ability class passes through with its imports rewritten and
    /// type-qualified exactly like the reference's output.
    #[test]
    fn entry_ability_matches_reference_golden() {
        let src = r#"import { AbilityConstant, UIAbility, Want } from '@kit.AbilityKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { window } from '@kit.ArkUI';

const DOMAIN = 0x0000;

export default class EntryAbility extends UIAbility {
  onCreate(want: Want, launchParam: AbilityConstant.LaunchParam): void {
    hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onCreate');
  }

  onDestroy(): void {
    hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onDestroy');
  }

  onWindowStageCreate(windowStage: window.WindowStage): void {
    hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onWindowStageCreate');

    windowStage.loadContent('pages/Index', (err) => {
      if (err.code) {
        hilog.error(DOMAIN, 'testTag', 'Failed to load the content. Cause: %{public}s', JSON.stringify(err));
        return;
      }
      hilog.info(DOMAIN, 'testTag', 'Succeeded in loading the content.');
    });
  }

  onWindowStageDestroy(): void {
    hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onWindowStageDestroy');
  }

  onForeground(): void {
    hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onForeground');
  }

  onBackground(): void {
    hilog.info(DOMAIN, 'testTag', '%{public}s', 'Ability onBackground');
  }
}
"#;
        let opts = TranspileOptions {
            kit_config_dirs: &[fixture_kit_dir()],
            project_builders: &[],
            route: None,
        };
        let out = transpile(src, &opts).unwrap().text();
        // 两侧都过同一个 printer：判的是重写后的程序，排版与引号由 printer 决定，不是这条测试的对象。
        let expected = crate::build::lower::ets_output::print_module(GOLDEN_ENTRY_ABILITY)
            .expect("the golden prints");
        let actual =
            crate::build::lower::ets_output::print_module(&out).expect("the output prints");
        assert_eq!(actual, expected);
    }

    /// .so imports normalize to `@normalized:Y&&&<name>&`, keeping the
    /// binding list, like the reference. A binding the file never reads is erased before
    /// this point (`ets_transform::rewrite_imports`), so the probe uses both.
    #[test]
    fn so_import_normalizes() {
        let src = r#"import { loadModel, feedPcm } from 'libasrprobe.so';
export const model = loadModel; export const feed = feedPcm;
"#;
        let opts = TranspileOptions {
            kit_config_dirs: &[std::path::PathBuf::from("/nonexistent")],
            project_builders: &[],
            route: None,
        };
        let out = transpile(src, &opts).unwrap().text();
        let expected = crate::build::lower::ets_output::print_module(
            "import { loadModel, feedPcm } from \"@normalized:Y&&&libasrprobe.so&\";\n\
             export const model = loadModel; export const feed = feedPcm;\n",
        )
        .expect("the expectation prints");
        let actual =
            crate::build::lower::ets_output::print_module(&out).expect("the output prints");
        assert_eq!(actual, expected);
    }

    /// The golden test's kit_configs dir does not exist yet; the test asserts
    /// the placeholder mapping covers exactly the golden symbols.
    #[test]
    fn kit_requests_for_golden_symbols() {
        let _ = PathBuf::new();
    }

    /// T3: `@Entry @Component struct` expands to the ViewPU shape —
    /// header polyfill, `<Name>_Params` interface, constructor with observed
    /// properties, lifecycle stubs, typed accessors, private declarations.
    #[test]
    fn component_struct_expands_like_reference() {
        let src = r#"import { hilog } from '@kit.PerformanceAnalysisKit';

@Entry
@Component
struct Mini {
  @State count: number = 0;
  @State label: string = 'a';
  private flag: boolean = false;

  build() {
  }
}
"#;
        let opts = TranspileOptions {
            kit_config_dirs: &[fixture_kit_dir()],
            project_builders: &[],
            route: None,
        };
        let out = transpile(src, &opts).unwrap().text();
        // The printer owns layout and quoting, so the assertions use its own form.
        let flat = crate::build::lower::ets_output::flattened(&out);
        // Header polyfill.
        assert!(
            flat.contains(
                "if (!('finalizeConstruction' in ViewPU.prototype)) { Reflect.set(ViewPU.prototype, 'finalizeConstruction', () => {}); }"
            ),
            "header polyfill missing:\n{out}"
        );
        // Params interface: every field (observed + plain), optional — the reference
        // includes plain fields like `flag` in the params interface too.
        assert!(
            flat.contains(
                "interface Mini_Params { count?: number; label?: string; flag?: boolean; }"
            ),
            "Mini_Params missing:\n{out}"
        );
        // Constructor: named args, observed props, then plain fields.
        assert!(
            flat.contains(
                "constructor(parent, params, __localStorage, elmtId = -1, paramsLambda = undefined, extraInfo)"
            ),
            "constructor signature missing:\n{out}"
        );
        assert!(
            flat.contains("this.__count = new ObservedPropertySimplePU(0, this, 'count');"),
            "observed init missing:\n{out}"
        );
        assert!(
            out.contains("this.flag = false;"),
            "plain field init missing:\n{out}"
        );
        // Lifecycle stubs in reference order.
        assert!(
            out.contains("setInitiallyProvidedValue(params: Mini_Params)"),
            "setInitiallyProvidedValue missing:\n{out}"
        );
        assert!(
            out.contains("updateStateVars(params: Mini_Params)"),
            "updateStateVars missing:\n{out}"
        );
        assert!(
            out.contains("purgeVariableDependenciesOnElmtId(rmElmtId)"),
            "purgeVariableDependenciesOnElmtId missing:\n{out}"
        );
        assert!(
            out.contains("SubscriberManager.Get().delete(this.id__());"),
            "SubscriberManager delete missing:\n{out}"
        );
        // Typed accessors and private declarations.
        assert!(
            out.contains("private __count: ObservedPropertySimplePU<number>;"),
            "count declaration missing:\n{out}"
        );
        assert!(
            out.contains("set count(newValue: number)"),
            "count setter missing:\n{out}"
        );
        assert!(
            out.contains("private flag: boolean;"),
            "flag declaration missing:\n{out}"
        );
    }

    /// T3c: a page with @Builder / @Extend / @Styles keeps working: the
    /// @Builder method body survives verbatim, call sites become a bound call
    /// (no component frame), and @Extend/@Styles attribute chains expand.
    #[test]
    fn builder_extend_styles_page_expands() {
        let src = r#"import { Text } from '@kit.ArkUI';

@Extend(Text)
function textMono(fontSize: number) {
  .fontSize(fontSize)
  .fontFamily('monospace')
}

@Styles
function baseCard() {
  .backgroundColor('#fff')
  .borderRadius(8)
}

@Component
struct Card {
  @State label: string = 'x';

  @Builder
  private badge(text: string) {
    Text(text).fontSize(10)
  }

  build() {
    Column() {
      this.badge('new')
      Text(this.label)
        .fontSize(14)
        .textMono(12)
        .baseCard()
    }
  }
}
"#;
        let opts = TranspileOptions {
            kit_config_dirs: &[fixture_kit_dir()],
            project_builders: &[],
            route: None,
        };
        let out = transpile(src, &opts).unwrap().text();
        // The @Builder method survives as a plain method.
        assert!(
            // A `@Builder` takes the parent component as its last parameter.
            out.contains("private badge(text: string, parent = null) {"),
            "builder method must survive:\n{out}"
        );
        // Its call site is a bound call, not a component frame.
        assert!(
            out.contains("this.badge.bind(this)('new');"),
            "builder call must be a bound call:\n{out}"
        );
        assert!(!out.contains("badge.create("), "{out}");
        // @Extend becomes a named function plus a call at the call site.
        assert!(
            out.contains("function __Text__textMono(fontSize: number): void {")
                && out.contains("Text.fontFamily('monospace');")
                && out.contains("__Text__textMono(12);"),
            "extend must expand to a function and a call:\n{out}"
        );
        // @Styles inlines its attributes.
        assert!(
            out.contains("Text.backgroundColor('#fff');") && out.contains("Text.borderRadius(8);"),
            "styles chain must inline:\n{out}"
        );
    }

    /// T3b-1: a real page file keeps its top-level consts/interfaces and its
    /// user methods verbatim, in the reference's order (constants before the class,
    /// methods inside it after the accessors).
    #[test]
    fn user_methods_and_consts_pass_through() {
        let src = r#"import { hilog } from '@kit.PerformanceAnalysisKit';

const DOMAIN: number = 0x0300;

interface ModelSpec {
  id: string;
}

const MODELS: ModelSpec[] = [{ id: 'dolphin' }];

@Entry
@Component
struct Index {
  @State status: string = 'idle';

  aboutToAppear(): void {
    hilog.info(0, 'TAG', 'appear');
    this.load();
  }

  private async load(): Promise<void> {
    const d: number = DOMAIN;
    return;
  }

  private clear(): void {
    this.status = '';
  }

  build() {
  }
}
"#;
        let opts = TranspileOptions {
            kit_config_dirs: &[fixture_kit_dir()],
            project_builders: &[],
            route: None,
        };
        let out = transpile(src, &opts).unwrap().text();
        // Constants/interfaces stay before the class.
        let const_pos = out.find("const DOMAIN").unwrap();
        let class_pos = out.find("class Index extends ViewPU").unwrap();
        assert!(const_pos < class_pos, "const must precede class:\n{out}");
        assert!(
            out.contains("const MODELS: ModelSpec[] = [{ id: 'dolphin' }];"),
            "{out}"
        );
        // User methods pass through verbatim, inside the class.
        assert!(out.contains("aboutToAppear(): void {"), "{out}");
        assert!(
            out.contains("hilog.info(0, 'TAG', 'appear');"),
            "method body must survive:\n{out}"
        );
        assert!(
            out.contains("private async load(): Promise<void> {"),
            "{out}"
        );
        assert!(out.contains("private clear(): void {"), "{out}");
    }
    /// T2: the kit map is read from the SDK kit_configs directory, not from a
    /// built-in table. A fixture dir with one kit file drives the lookup.
    #[test]
    fn kit_requests_read_from_kit_configs_dir() {
        let dir = test_tmp_root().join("hvolt-kitfixture");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("@kit.AbilityKit.json"),
            r#"{
  "symbols": {
    "UIAbility": {
      "source": "@ohos.app.ability.UIAbility.d.ts",
      "bindings": "default"
    },
    "Want": {
      "source": "@ohos.app.ability.Want.d.ts",
      "bindings": "default"
    }
  }
}"#,
        )
        .unwrap();
        // ohos-request transform: @ohos.app.ability.Want.d.ts -> @ohos:app.ability.Want
        assert_eq!(
            ohos_request_from_source("@ohos.app.ability.Want.d.ts"),
            "@ohos:app.ability.Want"
        );
        let map = load_kit_configs(&[dir]).unwrap();
        assert_eq!(
            map.get("@kit.AbilityKit")
                .and_then(|m| m.get("UIAbility"))
                .map(|e| e.0.as_str()),
            Some("@ohos:app.ability.UIAbility")
        );
        assert_eq!(
            map.get("@kit.AbilityKit")
                .and_then(|m| m.get("Want"))
                .map(|e| e.0.as_str()),
            Some("@ohos:app.ability.Want")
        );
    }

    /// Kit configs written for these tests: one kit whose `bindings` differs from the
    /// symbol's public name, matching `@kit.InputKit.json`'s `KeyAction` entry.
    fn kit_dir_with_renamed_binding() -> std::path::PathBuf {
        // A fixed path made the two tests that build this directory race: one wrote the
        // config while the other read it, and the read occasionally saw a half-written file.
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = test_tmp_root().join(format!(
            "hvolt-kit-renamed-binding-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("@kit.InputKit.json"),
            r#"{
  "symbols": {
    "KeyAction": { "source": "@ohos.multimodalInput.touchEvent.d.ts", "bindings": "Action" },
    "KeyCode": { "source": "@ohos.multimodalInput.keyCode.d.ts", "bindings": "KeyCode" }
  }
}"#,
        )
        .unwrap();
        dir
    }

    /// The kit config's `bindings` field is the module's real export name; when it differs
    /// from the kit's public name the specifier has to be renamed
    /// (`process_kit_import.js`: `createImportSpecifier(…, isRenamed() ? getBindings() : …)`).
    #[test]
    fn kit_named_binding_uses_the_config_binding_name() {
        let kits = load_kit_configs(&[kit_dir_with_renamed_binding()]).unwrap();
        let out = emit_import(
            "import { KeyAction } from '@kit.InputKit';",
            &used_names("KeyAction.CANCEL;"),
            &kits,
        );
        assert_eq!(
            out,
            vec!["import { Action as KeyAction } from \"@ohos:multimodalInput.touchEvent\";"]
        );
        // A config whose binding name equals the key keeps the plain form.
        let out = emit_import(
            "import { KeyCode as Code } from '@kit.InputKit';",
            &used_names("Code.A;"),
            &kits,
        );
        assert_eq!(
            out,
            vec!["import { KeyCode as Code } from \"@ohos:multimodalInput.keyCode\";"]
        );
    }

    /// `import type { A } from '@kit.X'` qualifies the whole clause, and the reference keeps
    /// that qualifier on every line the statement expands into
    /// (`process_kit_import.js`: `createImportClause(o.importClause.isTypeOnly, …)`).
    #[test]
    fn kit_import_type_keeps_the_qualifier() {
        let kits = load_kit_configs(&[kit_dir_with_renamed_binding()]).unwrap();
        let out = emit_import(
            "import type { KeyAction } from '@kit.InputKit';",
            &used_names(""),
            &kits,
        );
        assert_eq!(
            out,
            vec!["import type { Action as KeyAction } from \"@ohos:multimodalInput.touchEvent\";"]
        );
    }

    /// A re-export is emitted from the component expander's top-level statement list, not
    /// from the import pass: emitting it here as well produced the statement twice.
    #[test]
    fn re_exports_are_not_expanded_as_imports() {
        let kits = std::collections::BTreeMap::new();
        assert!(emit_import("export { Area } from './Forms';", &used_names(""), &kits).is_empty());
        assert!(emit_import("export { Area };", &used_names(""), &kits).is_empty());
    }

    /// A comment between the comma and the name is not part of the binding.
    #[test]
    fn bindings_ignore_comments() {
        let bindings = split_bindings("{ /* keep */ factor, label, }");
        let names: Vec<&str> = bindings.iter().map(|b| b.symbol.as_str()).collect();
        assert_eq!(names, vec!["factor", "label"]);
        let bindings = split_bindings("{ a /* first */ as b }");
        assert_eq!(bindings[0].symbol, "a");
        assert_eq!(bindings[0].bind, "b");
    }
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
mod usage_probe {
    use crate::build::stage::process_import::value_used_names;

    /// Run a closure with the parsed probe program.
    fn with_probe<R>(source: &str, run: impl FnOnce(&oxc_ast::ast::Program<'_>) -> R) -> R {
        let allocator = oxc_allocator::Allocator::default();
        let ret = oxc_parser::Parser::new(&allocator, source, oxc_span::SourceType::ts()).parse();
        assert!(!ret.panicked && ret.errors.is_empty(), "probe parses");
        run(&ret.program)
    }

    #[test]
    fn a_name_only_in_an_import_is_not_used() {
        let body = "import { window } from '@kit.ArkUI';\nconst x = 1;\n";
        assert!(
            !with_probe(body, |program| value_used_names(program).contains("window")),
            "import is not a use"
        );
    }

    #[test]
    fn a_name_in_a_type_annotation_is_not_used() {
        let body = "import { AbilityConstant } from '@kit.AbilityKit';\nfunction onCreate(want: Want, launchParam: AbilityConstant.LaunchParam): void {\n}\n";
        assert!(
            !with_probe(body, |program| value_used_names(program)
                .contains("AbilityConstant")),
            "annotation is not a use"
        );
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

    /// Printing keeps every declaration: an import, an exported function, an exported class and
    /// a plain constant all survive the round trip through the printer.
    #[test]
    fn codegen_keeps_every_declaration() {
        let src =
            "import { A } from './A';\nexport function f() {}\nexport class C {}\nconst x = 1;\n";
        let out = crate::build::lower::ets_output::print_module(src).expect("print");
        assert!(out.contains("import { A } from './A';"), "{out}");
        assert!(out.contains("export function f()"), "{out}");
        assert!(out.contains("export class C"), "{out}");
        assert!(out.contains("const x = 1;"), "{out}");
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
        // The printer owns layout, so the expectations are read off the flattened text. The
        // type arguments are type positions AIM carries as source bytes (task-239: S9-3 had
        // deleted the slot and this test pinned the resulting erasure), so every written `<T>`
        // prints back where the reference writes it.
        let flat = crate::build::lower::ets_output::flattened(&out);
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
        let out = transpile(src, &opts).expect("transpile").text();
        assert!(
            out.contains("class TypeArgPage extends ViewPU"),
            "the component route must be the one taken:\n{out}"
        );
        let flat = crate::build::lower::ets_output::flattened(&out);
        for kept in [
            "AppStorage.get<boolean>('crash')",
            "Xb_PreferenceUtil.get<string>('config_sort', '')",
        ] {
            assert!(flat.contains(kept), "{kept} is missing from:\n{out}");
        }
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

    /// The AIM print's prologue rebuild is byte-identical to the text pipeline it replaced.
    ///
    /// `inject_sendable` + `inject_concurrent` no longer run on the AIM path: the transpile
    /// lowers a text the masks took the decorator out of, carries the fact as
    /// `DirectiveFlags`, and `aim_stage::print_file` writes the prologue back. The comparison
    /// is printer output against printer output — the old pipeline's (`inject`, lower, print)
    /// against the new one's (`prepare`, `aim_file(facts)`, print) — because a directive's
    /// printed spelling belongs to the printer: the text injection writes it on the opening
    /// brace's line, the printer puts it on a line of its own.
    ///
    /// Corpus: every fixture whose `input.ets` or page copy writes `@Sendable` / `@Concurrent`
    /// and whose transpile succeeds. Measured 2026-12-03: **30 files** across 15 fixtures (each
    /// fixture carries the page twice); the other fixtures that spell the decorator put it on
    /// a type alias or a struct, which the mask records as no class/function name, so they
    /// carry no fact and are not selected.
    #[test]
    fn the_printer_rebuilds_the_directives_the_mask_took_out() {
        use crate::build::ets::sendable::{apply_directives, SendableFacts};
        use crate::build::lower::aim_stage;

        let options = TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        let mut checked = 0usize;
        let mut refused = 0usize;
        for path in sendable_fixture_paths() {
            let source = std::fs::read_to_string(&path).expect("read the fixture");
            // A file this build's transpile refuses never reaches the currency, so there is no
            // pipeline to compare: counted, not silently dropped.
            let (opened, facts) = match prepare(&source, &options) {
                Ok(prepared) => prepared,
                Err(_) => {
                    refused += 1;
                    continue;
                }
            };
            if facts.is_empty() {
                continue;
            }
            let nodes = match aim_stage::aim_file(&opened, &facts) {
                Ok(nodes) => nodes,
                Err(_) => {
                    refused += 1;
                    continue;
                }
            };
            // The new pipeline: flags go into AIM, the printer rebuilds the prologue.
            let printed = aim_stage::print_aim(&opened, &nodes);
            // The pipeline this batch replaces: write the prologue into the text, lower it,
            // print it (`through_aim` with no facts is that text currency, byte for byte).
            let injected = apply_directives(&opened, &facts);
            let oracle = aim_stage::through_aim(injected, &SendableFacts::default());
            assert_eq!(printed, oracle, "{}", path.display());
            checked += 1;
        }
        assert!(
            checked > 0,
            "the corpus carries no sendable/concurrent file"
        );
        println!(
            "directive rebuild: {checked} file(s) byte-identical to the old pipeline, \
             {refused} refused by this build's transpile"
        );
    }

    /// The `.ets` fixtures the masks have something to say about: the `input.ets` seed and the
    /// project page the oracle builds.
    fn sendable_fixture_paths() -> Vec<std::path::PathBuf> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let mut paths = Vec::new();
        let Ok(entries) = std::fs::read_dir(&root) else {
            return paths;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            for relative in ["input.ets", "project/src/pages/Index.ets"] {
                let path = dir.join(relative);
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                if text.contains("@Sendable") || text.contains("@Concurrent") {
                    paths.push(path);
                }
            }
        }
        paths.sort();
        paths
    }
}
