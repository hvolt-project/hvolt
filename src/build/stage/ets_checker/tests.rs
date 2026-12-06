use super::check_a_snippet;

/// 10905228 的 `systemApi` 豁免：`Animator`（`"systemApi": true`）的属性名 `duration` 让给
/// 用户 struct，`Component3D`（`"systemApi": false`）的 `renderWidth` 不让。参考实现见
/// `component_map.js` 的 `COMPONENT_SYSTEMAPI_NAMES` 填充与
/// `validate_ui_syntax.js::validateStruct`。
///
/// 两半都要发：判据是 **JSON 侧**（`BUILDIN_STYLE_NAMES`），豁免名单 `COMMON_SYSTEMAPI_NAMES`
/// 是随声明侧那张表一起发布的。只发声明侧的话 `10905228` 永远为假 —— 那是拆表之前的口径。
fn publish_systemapi_tables() {
    use std::collections::{HashMap, HashSet};
    crate::build::stage::program::install_components_for_test(super::ComponentTables::from_parts(
        HashMap::from([
            (
                "Animator".to_string(),
                HashSet::from(["duration".to_string()]),
            ),
            (
                "Component3D".to_string(),
                HashSet::from(["renderWidth".to_string()]),
            ),
        ]),
        HashSet::new(),
        HashMap::new(),
        HashMap::new(),
    ));
    crate::build::stage::program::install_builtin_style_tables_for_test(
        super::BuiltinStyleTables::from_parts(
            HashMap::from([
                (
                    "Animator".to_string(),
                    HashSet::from(["duration".to_string()]),
                ),
                (
                    "Component3D".to_string(),
                    HashSet::from(["renderWidth".to_string()]),
                ),
            ]),
            HashSet::from(["Animator".to_string(), "Component3D".to_string()]),
            HashSet::new(),
            HashSet::from(["duration".to_string()]),
        ),
    );
}

/// 线程间不共享（`COMPONENT_ATTRIBUTES` 是 `thread_local!`），但同一进程里留着这张表
/// 会让后面的用例少看到 10905228，所以用完就收回 —— 两半都收。
fn clear_systemapi_tables() {
    use std::collections::{HashMap, HashSet};
    crate::build::stage::program::install_components_for_test(super::ComponentTables::from_parts(
        HashMap::new(),
        HashSet::new(),
        HashMap::new(),
        HashMap::new(),
    ));
    crate::build::stage::program::install_builtin_style_tables_for_test(
        super::BuiltinStyleTables::from_parts(
            HashMap::new(),
            HashSet::new(),
            HashSet::new(),
            HashSet::new(),
        ),
    );
}

fn declaration_codes(source: &str) -> Vec<&'static str> {
    let allocator = super::Allocator::default();
    let view = super::parser_view(source);
    let parsed = super::Parser::new(
        &allocator,
        &view,
        super::SourceType::default().with_typescript(true),
    )
    .parse();
    super::declaration_decorator_violations(&parsed.program, source)
        .into_iter()
        .map(|(_, code, _)| code)
        .collect()
}

#[test]
fn a_systemapi_attribute_name_is_not_a_struct_name_clash() {
    publish_systemapi_tables();
    assert!(
        !declaration_codes("@Component\nstruct duration {\n}\n").contains(&"10905228"),
        "duration 是 systemApi 组件的属性名，不该报 10905228"
    );
    clear_systemapi_tables();
}

#[test]
fn a_plain_attribute_name_still_clashes_with_a_struct_name() {
    publish_systemapi_tables();
    assert!(
        declaration_codes("@Component\nstruct renderWidth {\n}\n").contains(&"10905228"),
        "renderWidth 不属于 systemApi 组件，仍要报 10905228"
    );
    clear_systemapi_tables();
}

/// The two sides **disagreeing** is the only shape that can tell them apart, so this publishes
/// a pair with one real name on each side: `singleLine` (in `rich_editor.d.ts`, absent from its
/// JSON `attrs`) and `paddingTop` (in `components/common_attrs.json`, absent from
/// `common.d.ts`'s `CommonMethod`). Both are from P2 analysis §1.3 / §1.5.
fn with_disagreeing_tables(body: impl FnOnce()) {
    use std::collections::{HashMap, HashSet};
    crate::build::stage::program::install_components_for_test(super::ComponentTables::from_parts(
        HashMap::from([(
            "RichEditor".to_string(),
            HashSet::from(["singleLine".to_string()]),
        )]),
        HashSet::new(),
        HashMap::new(),
        HashMap::new(),
    ));
    crate::build::stage::program::install_builtin_style_tables_for_test(
        super::BuiltinStyleTables::from_parts(
            HashMap::from([("Text".to_string(), HashSet::from(["fontColor".to_string()]))]),
            HashSet::from(["Text".to_string()]),
            HashSet::from(["paddingTop".to_string()]),
            HashSet::new(),
        ),
    );
    body();
    crate::build::stage::program::install_components_for_test(super::ComponentTables::from_parts(
        HashMap::new(),
        HashSet::new(),
        HashMap::new(),
        HashMap::new(),
    ));
    crate::build::stage::program::install_builtin_style_tables_for_test(
        super::BuiltinStyleTables::from_parts(
            HashMap::new(),
            HashSet::new(),
            HashSet::new(),
            HashSet::new(),
        ),
    );
}

/// 声明侧独有的 208 个名字（`singleLine` 是其中一个）不能进 `10905228`：参考侧
/// `BUILDIN_STYLE_NAMES.has("singleLine")` 为假。拆表前这条用例是**红**的。
#[test]
fn a_declaration_only_attribute_name_is_not_10905228() {
    with_disagreeing_tables(|| {
        assert!(
            !declaration_codes("@Component\nstruct singleLine {\n}\n").contains(&"10905228"),
            "singleLine 只在声明里（208 个名字之一），10905228 判的是 JSON 侧"
        );
    });
}

/// 反方向：`paddingTop` 在 `components/common_attrs.json` 里有、`common.d.ts` 的
/// `CommonMethod` 里没有，所以拆表前 `struct paddingTop {}` 一条诊断都没有。
#[test]
fn a_common_attrs_only_name_is_10905228() {
    with_disagreeing_tables(|| {
        assert!(
            declaration_codes("@Component\nstruct paddingTop {\n}\n").contains(&"10905228"),
            "paddingTop 是 COMMON_ATTRS 的成员，10905228 要报"
        );
    });
}

/// 同文件声明的 `@Styles` 名也是 `10905228` 的判据：`collectStyles`
/// （`validate_ui_syntax.js`）把名字塞进 `BUILDIN_STYLE_NAMES`，`struct <名字>` 于是撞上
/// 「内建属性名」。
///
/// 两半都判：写在 struct **之后**的那份同样生效 —— 参考侧是靠
/// `pre_process.js::preProcess` → `parseVisual` 的**第二遍** `validateUISyntax` 才看到本文件
/// 自己的名字（判名的那遍在前，登记的那遍在后），所以位置无关，只按文件收。
#[test]
fn a_local_styles_name_is_a_10905228_for_a_same_file_struct() {
    with_disagreeing_tables(|| {
        let after =
            "@Styles function padTop() {\n  .width(1)\n}\n\n@Component\nstruct padTop {\n}\n";
        assert!(
            declaration_codes(after).contains(&"10905228"),
            "@Styles 在前：同文件的 struct padTop 要报 10905228"
        );
        let before =
            "@Component\nstruct padTop {\n}\n\n@Styles function padTop() {\n  .width(1)\n}\n";
        assert!(
            declaration_codes(before).contains(&"10905228"),
            "@Styles 在后也报：参考侧靠第二遍 validateUISyntax 才看到本文件的名字"
        );
    });
}

/// 片段跑一遍，只取带位置的诊断：整文件级的两条（`10905231` / `10905402`）不属于
/// 任何一条片段规则，由各自的 fixture 覆盖。
fn lines(source: &str) -> Vec<String> {
    check_a_snippet("ets/pages/Index.ets", source)
        .into_iter()
        .filter(|diagnostic| diagnostic.line != 0)
        .map(|diagnostic| diagnostic.line())
        .collect()
}

#[test]
fn any_and_unknown_are_reported_at_the_type() {
    let source = "class A {\n  private payload: any = undefined;\n}\n";
    assert_eq!(
        lines(source),
        vec![
            "ERROR 10605008 ets/pages/Index.ets:2:20 Use explicit types instead of \"any\", \
             \"unknown\" (arkts-no-any-unknown)"
                .to_string()
        ]
    );
    let source = "class A {\n  private payload: unknown = 1;\n}\n";
    assert_eq!(lines(source).len(), 1);
}

#[test]
fn a_mismatched_literal_is_reported_at_the_property_name() {
    let source = "class A {\n  private count: number = \"three\";\n}\n";
    assert_eq!(
        lines(source),
        vec![
            "ERROR 10505001 ets/pages/Index.ets:2:11 Type 'string' is not assignable to type \
             'number'."
                .to_string()
        ]
    );
}

#[test]
fn a_matching_literal_is_silent() {
    assert!(lines("class A {\n  private count: number = 3;\n}\n").is_empty());
}

#[test]
fn a_function_expression_is_an_error_and_a_definite_assertion_is_a_warning() {
    // A `@Component` struct needs one `build` (10905103), so the snippet carries it; the two
    // diagnostics under test are the ones below it.
    let source = "@Entry\n@Component\nstruct Index {\n  private value!: number;\n\n\
                  \x20 private tick = function () {\n    return 1;\n  };\n\n\
                  \x20 build() {\n    Column() {\n    }\n  }\n}\n";
    let reported = lines(source);
    assert_eq!(reported.len(), 2, "{reported:?}");
    // Sorted by position, which is what the comparison and the console both read.
    assert_eq!(
        reported[0],
        "WARN - ets/pages/Index.ets:4:3 Definite assignment assertions are not supported \
         (arkts-no-definite-assignment)"
    );
    assert_eq!(
        reported[1],
        "ERROR 10605046 ets/pages/Index.ets:6:18 Use arrow functions instead of function \
         expressions (arkts-no-func-expressions)"
    );
}

#[test]
fn a_state_field_and_a_method_of_one_name_collide_and_its_call_site_is_not_callable() {
    let source = "@Entry\n@Component\nstruct Index {\n  @State private sdkState: string = \
                  \'\';\n\n  private sdkState(): string {\n    return \'disk\';\n  }\n\n  build() \
                  {\n    Column() {\n      Text(this.sdkState())\n    }\n  }\n}\n";
    let reported = lines(source);
    assert_eq!(reported.len(), 3, "{reported:?}");
    assert!(reported
        .iter()
        .any(|line| line
            == "ERROR 10505001 ets/pages/Index.ets:4:18 Duplicate identifier \'sdkState\'."));
    assert!(reported
        .iter()
        .any(|line| line
            == "ERROR 10505001 ets/pages/Index.ets:6:11 Duplicate identifier \'sdkState\'."));
    assert!(reported.iter().any(|line| line
        == "ERROR 10505001 ets/pages/Index.ets:12:17 This expression is not callable. Type \
           \'String\' has no call signatures."));
}

#[test]
fn an_arrow_function_is_silent() {
    assert!(lines("class A {\n  private tick = () => 1;\n}\n").is_empty());
}

#[test]
fn a_side_effect_kit_import_is_reported_at_the_statement() {
    let source = "import \"@kit.AbilityKit\";\n\n@Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n    }\n  }\n}\n";
    let reported = lines(source);
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert_eq!(
        reported[0],
        "ERROR 10311008 ets/pages/Index.ets:1:1 Can not use empty import(side-effect \
         import) statement with Kit '@kit.AbilityKit'."
    );
}

#[test]
fn an_unparseable_source_is_skipped_rather_than_judged() {
    assert!(lines("@Entry @@@ struct {").is_empty());
}

#[test]
fn a_decorator_body_the_parser_rejects_does_not_hide_the_declarations() {
    // `@Extend` bodies are attribute chains — `{ .fontSize(12) }` — which no TypeScript
    // parser reads. The field above them is still the file's own declaration.
    let source = "@Extend(Text)\nfunction wide() {\n  .fontSize(12)\n}\n\n\
                  @Entry\n@Component\nstruct Index {\n  private count: number = \"three\";\n\
                  \n  build() {\n    Column() {\n      Text('x')\n    }\n  }\n}\n";
    let reported = lines(source);
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert!(reported[0].starts_with("ERROR 10505001 ets/pages/Index.ets:9:11 "));
}

/// 内建装饰器与自定义装饰器叠在同一个成员上（10905312）。
///
/// 锚点是**内建那一个**装饰器的 `@`，不是行首那个 —— 两种顺序都实测过：
/// `probe-customdeco-mixed` 15:3（`@State @Deco.State('k') mixed`）与
/// `probe-customdeco-rev` 15:20（`@Deco.State('k') @State rev`）；
/// `fixtures/member-multi-builtin` 4:3 的 `@State @Local value` 是同一形状的 V2 版本。
#[test]
fn a_custom_decorator_on_a_state_member_is_reported_at_the_inner_at() {
    let source = "class Deco {\n  static State(key: string): (target: Object, name: string) => \
                  void {\n    return (target: Object, name: string) => {\n    };\n  }\n}\n\n\
                  @Entry\n@Component\nstruct Index {\n  @State @Deco.State('k') mixed: number = \
                  0;\n\n  build() {\n    Column() {\n      Text(`${this.mixed}`)\n    }\n  }\n}\n";
    assert_eq!(
        lines(source),
        vec![
            "ERROR 10905312 ets/pages/Index.ets:11:3 The inner decorator '@State' cannot be \
             used together with custom decorator."
                .to_string()
        ]
    );
    // 同样的成员、顺序反过来：锚点仍在 `@State` 的 `@`。缩进 2 + `@Deco.State('k')` 16 +
    // 空格 1 = `@State` 的 `@` 在第 20 列。
    let custom_first = source.replace(
        "@State @Deco.State('k') mixed: number = 0;",
        "@Deco.State('k') @State mixed: number = 0;",
    );
    assert_eq!(
        lines(&custom_first),
        vec![
            "ERROR 10905312 ets/pages/Index.ets:11:20 The inner decorator '@State' cannot be \
             used together with custom decorator."
                .to_string()
        ]
    );
    // `@Watch` 是内建成员装饰器，`@Watch('onMixed') @State value` 是合法组合，不报
    // （`fixtures/probe-memopt-decorators:31` 的参考侧也是空的）。被调的 `onMixed` 必须是
    // 真方法，否则是另一条规则（10905301）在报。
    let with_watch = source.replace(
        "@State @Deco.State('k') mixed: number = 0;",
        "@Watch('onMixed') @State mixed: number = 0;\n\n  onMixed(): void {\n  }",
    );
    let reported = lines(&with_watch);
    assert!(reported.is_empty(), "{reported:?}");
}

/// 自定义装饰器成员没有初始化值时报 10605999，锚在成员名（`probe-customdeco-noinit-bad`
/// 15:20）。可选成员、带初始化值、成员上还有内建装饰器这三种形状不报。
#[test]
fn a_custom_decorator_member_without_an_initializer_is_reported_at_its_name() {
    let skeleton = "class Deco {\n  static State(key: string): (target: Object, name: string) \
                    => void {\n    return (target: Object, name: string) => {\n    };\n  }\n}\
                    \n\n@Entry\n@Component\nstruct Index {\n  MEMBER\n\n  build() {\n    \
                    Column() {\n      Text('x')\n    }\n  }\n}\n";
    let reported = lines(&skeleton.replace("MEMBER", "@Deco.State('k') value: number;"));
    assert_eq!(
        reported,
        vec![
            "ERROR 10605999 ets/pages/Index.ets:11:20 Property 'value' has no initializer \
             and is not definitely assigned in the constructor."
                .to_string()
        ]
    );
    // 可选成员：`@State` 那条对 `optional?: number` 也是空的，自定义这条同口径
    // （`probe-customdeco-opt` 的参考侧空）。
    let optional = lines(&skeleton.replace("MEMBER", "@Deco.State('k') value?: number;"));
    assert!(optional.is_empty(), "{optional:?}");
    // 带初始化值：参考侧空（`probe-customdeco-noinit`）。
    let initialized = lines(&skeleton.replace("MEMBER", "@Deco.State('k') value: number = 0;"));
    assert!(initialized.is_empty(), "{initialized:?}");
    // 成员上还有内建装饰器时不是「自定义」成员：`@Prop @Watch('onOptionsChanged') options:
    // ProbeOptions;` 同样没有初始化值，参考侧不报（`fixtures/trailing-comment:80` 的形状）。
    let inner_too = lines(&skeleton.replace(
        "MEMBER",
        "@Prop @Watch('onOptionsChanged') options: ProbeOptions;\n\n  onOptionsChanged(): \
         void {\n  }",
    ));
    assert!(inner_too.is_empty(), "{inner_too:?}");
}

/// 带自定义装饰器、**没有类型注解**的成员出另外两条码：`10605008` 锚在本行第一个装饰器的
/// `@`（且只在连初始化值也没有时才出，因为初始化值会把类型推断出来），`10905305` 锚在成员名
/// 且与初始化值无关。与 `10605999`（有类型、无初始化值）分开判。
/// 实测：`probe-customdeco-notype` 15:3 + 15:20、`-notype-plain` 11:3 + 11:10、
/// `-notype-init` 只有 10905305 14:20。
#[test]
fn a_custom_decorator_member_without_a_type_is_reported_at_the_decorator_and_its_name() {
    let skeleton = "function Plain(target: Object, name: string): void {\n}\n\n\
                    class Deco {\n  static State(key: string): (target: Object, name: string) \
                    => void {\n    return (target: Object, name: string) => {\n    };\n  }\n}\
                    \n\n@Entry\n@Component\nstruct Index {\n  MEMBER\n\n  build() {\n    \
                    Column() {\n      Text('x')\n    }\n  }\n}\n";
    let untyped = lines(&skeleton.replace("MEMBER", "@Deco.State('k') value;"));
    assert_eq!(
        untyped,
        vec![
            "ERROR 10605008 ets/pages/Index.ets:14:3 Use explicit types instead of \"any\", \
             \"unknown\" (arkts-no-any-unknown)"
                .to_string(),
            "ERROR 10905305 ets/pages/Index.ets:14:20 The property 'value' must specify a type."
                .to_string(),
        ]
    );
    // `@Plain value;`：纯标识符的自定义装饰器，两条的来源与锚点一样。
    let plain = lines(&skeleton.replace("MEMBER", "@Plain value;"));
    assert_eq!(
        plain,
        vec![
            "ERROR 10605008 ets/pages/Index.ets:14:3 Use explicit types instead of \"any\", \
             \"unknown\" (arkts-no-any-unknown)"
                .to_string(),
            "ERROR 10905305 ets/pages/Index.ets:14:10 The property 'value' must specify a type."
                .to_string(),
        ]
    );
    // 有初始化值：类型被推断出来，`any/unknown` 那条不出，只有 10905305。
    let initialized = lines(&skeleton.replace("MEMBER", "@Deco.State('k') value = 0;"));
    assert_eq!(
        initialized,
        vec![
            "ERROR 10905305 ets/pages/Index.ets:14:20 The property 'value' must specify a type."
                .to_string()
        ]
    );
}

/// 没有类型注解时，mixed 成员只留「没写类型」那两条：`10905303` / `10605999`（`@State` 路径）
/// 与 `10905312` 都不出（实测 `probe-customdeco-notype-mixed` 的 golden 只有 14:3 与 14:27 两条）。
/// 有类型注解的 mixed 成员反过来仍以 10905312 为主（`probe-customdeco-mixed` 15:3）。
#[test]
fn an_untyped_mixed_member_keeps_only_the_type_rules() {
    let skeleton = "class Deco {\n  static State(key: string): (target: Object, name: string) \
                    => void {\n    return (target: Object, name: string) => {\n    };\n  }\n}\
                    \n\n@Entry\n@Component\nstruct Index {\n  MEMBER\n\n  build() {\n    \
                    Column() {\n      Text('x')\n    }\n  }\n}\n";
    let untyped = lines(&skeleton.replace("MEMBER", "@State @Deco.State('k') mixed;"));
    assert_eq!(
        untyped,
        vec![
            "ERROR 10605008 ets/pages/Index.ets:11:3 Use explicit types instead of \"any\", \
             \"unknown\" (arkts-no-any-unknown)"
                .to_string(),
            "ERROR 10905305 ets/pages/Index.ets:11:27 The property 'mixed' must specify a type."
                .to_string(),
        ]
    );
    // 有初始化值、没有类型注解：只剩 10905305（由内建 `@State` 那条 V1 规则出，不重复）。
    let initialized = lines(&skeleton.replace("MEMBER", "@State @Deco.State('k') mixed = 0;"));
    assert_eq!(
        initialized,
        vec![
            "ERROR 10905305 ets/pages/Index.ets:11:27 The property 'mixed' must specify a type."
                .to_string()
        ]
    );
    // 有类型注解：回到 10905312，锚在内建装饰器的 `@`。
    let typed = lines(&skeleton.replace("MEMBER", "@State @Deco.State('k') mixed: number = 0;"));
    assert_eq!(
        typed,
        vec![
            "ERROR 10905312 ets/pages/Index.ets:11:3 The inner decorator '@State' cannot be \
             used together with custom decorator."
                .to_string()
        ]
    );
}

/// 装饰器 + 声明关键字 + 名字是**顶层声明**，不是成员：`@Styles function …`、
/// `@Extend(Text) function …`、`@Builder function …` 都不许出「没写类型」那两条
/// （实测 `fixtures/reusable-guard-boundary:277` 被误报成 277:1 的 10605008 与 277:9 的
/// 10905305，把 `function` 当成了成员名）。三种都写在 struct 之后 —— 那是误报漏出来的前提。
#[test]
fn a_top_level_decorated_declaration_is_not_a_member() {
    let source = "@Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n    }\n  \
                  }\n}\n\n@Styles function globalStyle() {\n  .width(99)\n}\n\n\
                  @Extend(Text) function bold(size: number) {\n  .fontSize(size)\n}\n\n\
                  @Builder function card(title: string) {\n  Column() {\n    Text(title)\n  \
                  }\n}\n";
    let reported = lines(source);
    assert!(reported.is_empty(), "{reported:?}");
    // 反过来：`function` 是真成员名（后面紧跟 `:`）时判据照旧生效，排的是形状不是名字。
    let skeleton = "class Deco {\n  static State(key: string): (target: Object, name: string) \
                    => void {\n    return (target: Object, name: string) => {\n    };\n  }\n}\
                    \n\n@Entry\n@Component\nstruct Index {\n  MEMBER\n\n  build() {\n    \
                    Column() {\n      Text('x')\n    }\n  }\n}\n";
    let keyword_member = lines(&skeleton.replace("MEMBER", "@Deco.State('k') function: number;"));
    assert_eq!(
        keyword_member,
        vec![
            "ERROR 10605999 ets/pages/Index.ets:11:20 Property 'function' has no initializer \
             and is not definitely assigned in the constructor."
                .to_string()
        ]
    );
}
/// 函数类型的成员不是 Sendable 数据类型：两条 10605154，锚在成员名
/// （`probes/probe-sendable-fnmember` 的 4:3 / 5:3）。
const SENDABLE_FN_MEMBER: &str = "@Sendable\nclass FnBox {\n  cb?: () => void;\n  \
     named?: (n: number) => string;\n}\n\n@Entry\n@Component\nstruct Index {\n  \
     build() {\n    Column() {\n      Text('s')\n    }\n  }\n}\n";

fn codes(source: &str, code: &str) -> Vec<String> {
    lines(source)
        .into_iter()
        .filter(|line| line.contains(code))
        .collect()
}

#[test]
fn a_function_typed_member_of_a_sendable_class_is_not_sendable() {
    assert_eq!(
        codes(SENDABLE_FN_MEMBER, "10605154"),
        vec![
            "ERROR 10605154 ets/pages/Index.ets:3:3 Properties in \"Sendable\" classes and interfaces must have a Sendable data type (arkts-sendable-prop-types)"
                .to_string(),
            "ERROR 10605154 ets/pages/Index.ets:4:3 Properties in \"Sendable\" classes and interfaces must have a Sendable data type (arkts-sendable-prop-types)"
                .to_string(),
        ]
    );
    // 联合里的函数类型同样不是 Sendable（`probes/probe-rule-sendable-fn-union` 的 4:3）。
    let union =
        "@Sendable\nclass UnionFnBox {\n  cb?: (() => void) | undefined = undefined;\n}\n\n\
                 @Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n      \
                 Text('s')\n    }\n  }\n}\n";
    assert_eq!(codes(union, "10605154").len(), 1);
}

/// 类型参数算 Sendable 数据类型（`isSendableType` 的 `TypeParameter`）：
/// `value: T | undefined` 不报（`probes/probe-sendable-generic-extends` 零诊断）。
#[test]
fn a_type_parameter_is_a_sendable_data_type() {
    let source = "@Sendable\nclass Base2 {\n  a: number = 1;\n}\n\n@Sendable\n\
                  class GenericBox<T extends Base2> {\n  value: T | undefined = undefined;\n\
                  }\n\n@Sendable\nclass PlainBox<U> {\n  other: U | undefined = undefined;\n\
                  }\n\n@Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n      \
                  Text('s')\n    }\n  }\n}\n";
    assert!(codes(source, "10605154").is_empty(), "{:?}", lines(source));
}

/// 无体构造器没有实现：10505001，锚在最后一条声明；有实现体不报。
#[test]
fn a_constructor_declaration_without_implementation_is_reported() {
    let source = "class PlainCtorBox {\n  a: number = 1;\n  constructor();\n  \
                  method(): number {\n    return this.a;\n  }\n}\n\n\
                  @Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n      \
                  Text('s')\n    }\n  }\n}\n";
    assert_eq!(
        codes(source, "10505001"),
        vec![
            "ERROR 10505001 ets/pages/Index.ets:3:3 Constructor implementation is missing."
                .to_string()
        ]
    );
    let overload = "class PlainOverloadBox {\n  a: number = 1;\n  constructor();\n  \
                    constructor(a?: number) {\n    this.a = a ?? 1;\n  }\n}\n\n\
                    @Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n      \
                    Text('s')\n    }\n  }\n}\n";
    assert!(codes(overload, "10505001").is_empty());
}

/// `@Sendable` 的 typeAlias 右值必须是函数类型：非函数右值报 10605175，锚在右值起点。
#[test]
fn a_sendable_type_alias_must_be_a_function_type() {
    let tuple = "@Sendable\nexport type Pair = [number, number];\n\n@Entry\n@Component\n\
                 struct Index {\n  build() {\n    Column() {\n      Text('s')\n    }\n  }\n}\n";
    assert_eq!(
        codes(tuple, "10605175"),
        vec![
            "ERROR 10605175 ets/pages/Index.ets:2:20 Only \"FunctionType\" can declare \"Sendable\" typeAlias (arkts-sendable-typeAlias-declaration)"
                .to_string()
        ]
    );
    let primitive = "@Sendable\nexport type Num = number;\n\n@Entry\n@Component\n\
                     struct Index {\n  build() {\n    Column() {\n      Text('s')\n    }\n  }\n}\n";
    assert_eq!(codes(primitive, "10605175").len(), 1);
    let function = "@Sendable\nexport type Callback = (n: number) => string;\n\n@Entry\n\
                    @Component\nstruct Index {\n  build() {\n    Column() {\n      \
                    Text('s')\n    }\n  }\n}\n";
    assert!(codes(function, "10605175").is_empty());
}

/// `@Sendable` 后面跟别的装饰符不改变声明节点 kind：不报 10605180；挂在 struct 上才报，
/// 并补一条 WARN（`fixtures/arkts-sendable-decorator` 的 2:1 / 2:2）。
#[test]
fn a_second_decorator_does_not_make_sendable_limited() {
    let observed = "@Sendable\n@Observed\nclass ObservedBox {\n  a: number = 1;\n}\n\n\
                    @Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n      \
                    Text('s')\n    }\n  }\n}\n";
    assert!(
        codes(observed, "10605180").is_empty(),
        "{:?}",
        lines(observed)
    );
    let on_struct = "@Sendable\n@Component\nstruct ShareComponent {\n  build() {\n    \
                    Column() {\n      Text('x')\n    }\n  }\n}\n";
    let reported = codes(on_struct, "10605180");
    assert_eq!(
        reported,
        vec![
            "ERROR 10605180 ets/pages/Index.ets:1:1 The \"@Sendable\" decorator can only be used on \"class\", \"function\" and \"typeAlias\" (arkts-sendable-decorator-limited)"
                .to_string()
        ]
    );
    assert!(lines(on_struct)
        .iter()
        .any(|line| line.contains("The struct 'ShareComponent' use invalid decorator.")));
}
/// 只取某个码的行（`-` 是无码 WARN 的码位，按第二个字段精确比）。
fn with_code(source: &str, code: &str) -> Vec<String> {
    lines(source)
        .into_iter()
        .filter(|line| line.split(' ').nth(1) == Some(code))
        .collect()
}

/// `checkNestedComponents`（log_message_collection.js@2106..3165）：
/// 四个分支都是「父类型 × 子标志」，锚在子组件表达式起点。
#[test]
fn a_v1_component_cannot_hold_a_reusablev2_child() {
    let source = "@Component\nstruct Parent {\n  build() {\n    Column() {\n      \
                  Kid({})\n    }\n  }\n}\n\n@ComponentV2\n@ReusableV2\nstruct Kid {\n  \
                  build() {\n    Column() {\n    }\n  }\n}\n";
    assert_eq!(
        with_code(source, "10905244"),
        vec![
            "ERROR 10905244 ets/pages/Index.ets:5:7 A custom component decorated with \
             '@Component' cannot contain child components decorated with '@ReusableV2'."
                .to_string()
        ]
    );
}

#[test]
fn a_reusable_v1_component_cannot_hold_a_reusablev2_child() {
    let source = "@Component\n@Reusable\nstruct Parent {\n  build() {\n    Column() {\n      \
                  Kid({})\n    }\n  }\n}\n\n@ComponentV2\n@ReusableV2\nstruct Kid {\n  \
                  build() {\n    Column() {\n    }\n  }\n}\n";
    assert_eq!(with_code(source, "10905245").len(), 1);
}

/// 反向：`@ReusableV2` 父里出现 V1 `@Reusable` 子。
#[test]
fn a_reusablev2_parent_cannot_hold_a_reusable_v1_child() {
    let source = "@ComponentV2\n@ReusableV2\nstruct Parent {\n  build() {\n    Column() {\n      \
                  Kid({})\n    }\n  }\n}\n\n@Component\n@Reusable\nstruct Kid {\n  build() {\n    \
                  Column() {\n    }\n  }\n}\n";
    assert_eq!(with_code(source, "10905246").len(), 1);
    // 同一条边在 V2 普通组件父下只是无码 WARN，不是 10905246。
    assert!(with_code(source, "10905244").is_empty());
    assert!(with_code(source, "10905245").is_empty());
}

/// `@ComponentV2`（不带 `@ReusableV2`）父 + `@Reusable` 子 = 无码 WARN，非 ERROR。
#[test]
fn a_componentv2_parent_only_warns_about_a_reusable_child() {
    let source = "@ComponentV2\nstruct Parent {\n  build() {\n    Column() {\n      Kid({})\n    \
                  }\n  }\n}\n\n@Component\n@Reusable\nstruct Kid {\n  build() {\n    Column() \
                  {\n    }\n  }\n}\n";
    let warned = with_code(source, "-");
    assert_eq!(warned.len(), 1, "{:?}", lines(source));
    assert!(warned[0].starts_with("WARN - ets/pages/Index.ets:5:7 "));
    assert!(warned[0].ends_with(
        "When a custom component is decorated with '@ComponentV2' and contains a child \
         decorated with '@Reusable', the child component will not create."
    ));
    assert!(with_code(source, "10905246").is_empty());
}

/// `checkTwoWayComputed`（@690..1134）：锚在 `this.X`，且要求 `X` 是 `@Computed` getter、
/// 当前 struct 是 `@ComponentV2`。
#[test]
fn a_computed_getter_cannot_be_two_way_bound() {
    let source = "@ComponentV2\nstruct Parent {\n  count: number = 0;\n\n  @Computed\n  \
                  get doubled(): number {\n    return this.count * 2;\n  }\n\n  build() {\n    \
                  Column() {\n      Kid({ v: this.doubled!! })\n    }\n  }\n}\n\n\
                  @ComponentV2\nstruct Kid {\n  @Param v: number = 0;\n\n  build() {\n    \
                  Text(`${this.v}`)\n  }\n}\n";
    assert_eq!(
        with_code(source, "10905129"),
        vec![
            "ERROR 10905129 ets/pages/Index.ets:12:16 A property decorated by '@Computed' \
             cannot be used with two-bind syntax."
                .to_string()
        ]
    );
    // 同一个 getter 用普通属性绑（不带 `!!`）不报。
    let plain = source.replace("this.doubled!!", "this.doubled");
    assert!(with_code(&plain, "10905129").is_empty());
    // 不带 `@Computed` 的普通字段双向绑定不报。
    let not_computed = source.replace("@Computed\n  get doubled", "get doubled");
    assert!(with_code(&not_computed, "10905129").is_empty());
}

/// `checkIfNeedDollarEvent`（@1496..1908）：同一份对象字面量里 `X: …!!` 与 `$X` 同时存在，
/// 锚在**子组件表达式起点**。
#[test]
fn a_two_way_binding_forbids_assigning_the_generated_dollar_event() {
    let source = "@ComponentV2\nstruct Parent {\n  @Local value: number = 0;\n\n  build() {\n    \
                  Column() {\n      Kid({ v: this.value!!, $v: () => {} })\n    }\n  }\n}\n\n\
                  @ComponentV2\nstruct Kid {\n  @Param v: number = 0;\n  @Event $v: () => void;\n\
                  \n  build() {\n    Text(`${this.v}`)\n  }\n}\n";
    // 锚是 `Kid`（13 列 7），不是 `$v`。
    assert_eq!(
        with_code(source, "10905358"),
        vec![
            "ERROR 10905358 ets/pages/Index.ets:7:7 When the two-way binding syntax is used, \
             do not assign a value to '@Event' variable '$v' because the framework generates \
             the default assignment."
                .to_string()
        ]
    );
    // 只有 `$v`、没有 `v: …!!`：不报。
    let only_dollar = source.replace("v: this.value!!, ", "");
    assert!(with_code(&only_dollar, "10905358").is_empty());
}

/// `checkIfReuseV2InRepeatTemplate`（@3165..3412）：只认 `.template(…)` 的**第二实参**。
#[test]
fn a_reusablev2_child_is_refused_only_inside_repeat_template() {
    // `template(type: string, itemBuilder)`（SDK `component/repeat.d.ts:373`）：第二实参才是
    // 渲染回调，`processRepeatPropWithChild` 判的也是 `t[1].body`。
    let source = "@Component\nstruct Parent {\n  items: string[] = [];\n\n  build() {\n    \
                  Column() {\n      Repeat<string>(this.items)\n        .each((item: string) => \
                  {\n          Text(item)\n        })\n        .template('default', (item: \
                  string) => {\n          Kid({})\n        })\n    }\n  }\n}\n\n\
                  @ComponentV2\n@ReusableV2\nstruct Kid {\n  build() {\n    Column() {\n    \
                  }\n  }\n}\n";
    assert_eq!(with_code(source, "10905247").len(), 1);
    // 同一个 `@ReusableV2` 子组件放进 `.each` 的回调体：**不报** 10905247。
    // `.each` 分支把末位实参交给形参 `s`（默认 `!1`），只有 `.template` 分支传 `!0`；
    // 把 `.each` 判进去就是误报。
    let each = "@Component\nstruct Parent {\n  items: string[] = [];\n\n  build() {\n    \
                Column() {\n      Repeat<string>(this.items)\n        .each((item: string) => \
                {\n          Kid({})\n        })\n    }\n  }\n}\n\n\
                @ComponentV2\n@ReusableV2\nstruct Kid {\n  build() {\n    Column() {\n    \
                }\n  }\n}\n";
    assert!(with_code(each, "10905247").is_empty(), "{:?}", lines(each));
    // 两条校验互相独立：`.each` 里那个子组件照样命中嵌套规则 10905244
    // （`checkNestedComponents` 与 `checkIfReuseV2InRepeatTemplate` 是同一个调用点的两问）。
    assert_eq!(with_code(each, "10905244").len(), 1);
}

/// `checkUsageOfReuseAttribute` / `checkUsageOfReuseIdAttribute`：
/// 共用 `isReuseInV2(子)`，条件**相反**；锚在 `Child` 起点。
#[test]
fn reuse_and_reuseid_are_refused_on_opposite_children() {
    // 子不是（`@ComponentV2` + `@ReusableV2`）→ `.reuse(…)` 报、`.reuseId(…)` 不报。
    let plain = "@Component\nstruct Parent {\n  build() {\n    Column() {\n      \
                 Kid({}).reuse({})\n    }\n  }\n}\n\n@Component\nstruct Kid {\n  build() {\n    \
                 Column() {\n    }\n  }\n}\n";
    assert_eq!(with_code(plain, "10905248").len(), 1);
    assert!(with_code(plain, "10905249").is_empty());
    let plain_id = plain.replace(".reuse({})", ".reuseId('a')");
    assert_eq!(with_code(&plain_id, "10905249").len(), 0);
    // 子是（`@ComponentV2` + `@ReusableV2`）→ `.reuseId(…)` 报、`.reuse(…)` 不报。
    let v2 = "@ComponentV2\n@ReusableV2\nstruct Parent {\n  build() {\n    Column() {\n      \
              Kid({}).reuse({})\n    }\n  }\n}\n\n@ComponentV2\n@ReusableV2\nstruct Kid {\n  \
              build() {\n    Column() {\n    }\n  }\n}\n";
    assert!(with_code(v2, "10905248").is_empty());
    assert!(with_code(v2, "10905249").is_empty(), "{:?}", lines(v2));
    let v2_id = v2.replace(".reuse({})", ".reuseId('a')");
    assert_eq!(with_code(&v2_id, "10905249").len(), 1);
    assert!(with_code(&v2_id, "10905248").is_empty());
    // 没有实参就整段短路（`0<e.arguments.length` 不成立）。
    let no_argument = plain.replace(".reuse({})", ".reuse()");
    assert!(with_code(&no_argument, "10905248").is_empty());
}

/// `checkIfAssignToStaticProps`（@1908..2106）：子 struct 的 `static` 且无装饰器成员被
/// 构造实参初始化 → 无码 WARN，锚在该属性赋值起点。
#[test]
fn a_static_property_cannot_be_initialized_from_the_constructor() {
    let source = "@Component\nstruct Parent {\n  build() {\n    Column() {\n      \
                  Kid({ TAG: 'x', name: 'y' })\n    }\n  }\n}\n\n@Component\nstruct Kid {\n  \
                  static TAG: string = 'k';\n  name: string = '';\n\n  build() {\n    \
                  Column() {\n    }\n  }\n}\n";
    let warned = with_code(source, "-");
    assert_eq!(warned.len(), 1, "{:?}", lines(source));
    assert!(warned[0].starts_with("WARN - ets/pages/Index.ets:5:13 "));
    assert!(warned[0].ends_with(
        "Static property 'TAG' can not be initialized through the component constructor."
    ));
    // 名字对上但那是实例字段 → 不报；成员带装饰器 → 也不报。
    let instance = source.replace("Kid({ TAG: 'x', name: 'y' })", "Kid({ name: 'y' })");
    assert!(with_code(&instance, "-").is_empty());
    let decorated = source.replace("static TAG: string = 'k';", "@State TAG: string = 'k';");
    assert!(with_code(&decorated, "-").is_empty());
}

/// 非 ASCII 的**声明名**：这三处文本收集器都把 `name_len` 当字节数用，但取的是
/// `chars().count()`（字符数），`struct 中文组件` 会让 `source[from..]` 落在字符中间
/// panic。锚点也要落在组件名/`[` 的真实字节位置上。
#[test]
fn a_multibyte_declaration_name_does_not_panic() {
    let source = "struct 中文组件 {\n  Text('x')\n  Column() {\n  }\n}\n";
    let components: std::collections::HashSet<String> = ["Text", "Column"]
        .iter()
        .map(|name| name.to_string())
        .collect();
    let found = super::ui_in_struct_without_build(source, &components);
    // 组件名集合是 `HashSet`，命中顺序不是源码顺序：排序后比较锚点本身。
    let mut positions: Vec<usize> = found
        .iter()
        .filter(|(_, code, _)| *code == "10905236")
        .map(|(at, _, _)| *at)
        .collect();
    positions.sort_unstable();
    let mut expected = vec![source.find("Text").unwrap(), source.find("Column").unwrap()];
    expected.sort_unstable();
    assert_eq!(positions, expected, "{found:?}");

    let interface = "interface 接口 {\n  [key: string]: number;\n}\n";
    let found = super::index_signature_types(interface);
    let (at, spelling) = found
        .get("接口")
        .expect("the ASCII-named key is still read");
    assert_eq!(
        (*at, spelling.as_str()),
        (interface.find('[').unwrap(), "number")
    );

    assert!(
        super::record_alias_types("type 别名 = Record<string, number>;\n").contains_key("别名"),
        "the alias name is read past a multibyte declaration name"
    );
}

/// 多字节标识符不能让文本收集器在字符**中间**切 `&str`：`fixtures/unicode-comments`
/// 的 `@State 计数` / `标题` 就在 struct 体里，逐字节扫到中间那个字节就 panic，
/// 该 fixture 因此整份文件没有产出（oracle 的 `ACTUAL FAIL`）。
///
/// struct 名本身取 ASCII：非 ASCII 的**声明名**走另一条路，由
/// `a_multibyte_declaration_name_does_not_panic` 单独覆盖（`ui_in_struct_without_build`
/// 与 `index_signature_types` / `record_alias_types` 里的 `name_len` 现在都按字节数）。
#[test]
fn a_multibyte_member_name_does_not_break_the_text_collectors() {
    let source = "@Component\nstruct ChineseMembers {\n  static 标签: string = 'a'\n  @State \
                  计数: number = 0\n\n  build() {\n    Column() {\n      \
                  Text(`${this.计数}`)\n    }\n  }\n}\n";
    let reported = lines(source);
    assert!(
        !reported.iter().any(|line| line.contains("Static property")),
        "{reported:?}"
    );
}

/// `10905337`：不在 struct 上的生命周期装饰器。出处 `validate_ui_syntax.js` 的
/// `validateStructDecorator`（`@44459`，code `@44235` 一带）：八条里任何一条都报，
/// 锚在装饰器名的 TS `pos` —— `@` 的后一位。参考侧这一支**不问宿主节点种类**，
/// 属性与方法同一条。
#[test]
fn a_lifecycle_decorator_outside_a_struct_is_reported_at_its_name() {
    let source = "@Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n    }\n  \
                  }\n}\n\nclass Helper {\n  @ComponentInit\n  aboutToAppear(): void {}\n}\n";
    assert_eq!(
        lines(source),
        vec![
            "ERROR 10905337 ets/pages/Index.ets:11:4 The '@ComponentInit' decorator can only \
             be used with 'struct'."
                .to_string()
        ]
    );
}

/// `10905371`：struct 的**方法**上，除 `@ComponentReuse` 外的七条只要有形参就报
/// （`checkComponentReuseSyntax` `@18240` → `handleLifecycleDecorator` `@70965`）。
/// 锚是 TypeScript 的 `o.name.pos` —— 上一个 token 的末尾，也就是装饰器行的行末
/// （这里 `@ComponentAppear` 结束于 18，报 19）。
#[test]
fn a_lifecycle_method_with_parameters_is_reported_at_the_name_pos() {
    let source = "@Entry\n@Component\nstruct Index {\n  @ComponentAppear\n  \
                  onAppear(value: string): void {}\n\n  build() {\n    Column() {\n    \
                  }\n  }\n}\n";
    assert_eq!(
        lines(source),
        vec![
            "ERROR 10905371 ets/pages/Index.ets:4:19 Methods decorated with \
             '@ComponentAppear' cannot have input parameters."
                .to_string()
        ]
    );
}

/// `10905369`：`@Component` struct 里 `@ComponentReuse` 的形参不是唯一的
/// `Record`/`Object`/`ESObject`/`object`（`checkComponentV1Reuse` `@70461` 合
/// `checkParamsMethod` `@70613`），锚同上。
#[test]
fn a_component_reuse_parameter_must_be_a_record() {
    let source = "@Entry\n@Component\nstruct Index {\n  @ComponentReuse\n  \
                  reuse(param: string): void {}\n\n  build() {\n    Column() {\n    \
                  }\n  }\n}\n";
    assert_eq!(
        lines(source),
        vec![
            "ERROR 10905369 ets/pages/Index.ets:4:18 In a struct decorated with '@Component', \
             the function decorated with '@ComponentReuse' should have only one input \
             parameter of the following type: Record<string, Object | null | undefined>."
                .to_string()
        ]
    );
}

/// 已知缺口（`lifecycle-fix` 列的第 3 条，是「缺」不是「错」）：V2 的 `10905370` ——
/// `@ComponentV2` struct 上的 `@ComponentReuse` 带形参 —— 没有实现，参考侧那条
/// `if/else` 链的另一支还没有走。锁住现状：将来谁补上，这条测试会先红。
///
/// 另两处缺口不是靠测试能锁的：`10905337` 的触发面比参考侧窄（参考侧按遍历栈认
/// 「在不在 struct 里」，这里按文件与 AST 认 `declared_as_struct`）。
#[test]
fn the_v2_component_reuse_code_is_not_implemented_yet() {
    let source = "@Entry\n@ComponentV2\nstruct Index {\n  @ComponentReuse\n  \
                  reuse(param: string): void {}\n\n  build() {\n    Column() {\n    \
                  }\n  }\n}\n";
    let reported = lines(source);
    assert!(
        !reported.iter().any(|line| line.contains("10905370")),
        "{reported:?}"
    );
}

/// 接上 `process_ui_syntax::diagnostics` 的第一条证据：`wrapBuilder` 的实参不是本文件的
/// `@Builder` 函数时报 `10905109`（`process_ui_syntax.js` 主访问器 `f(e)` `@6364`，
/// code `@12222`；`pos` 是 `e.getStart()`，即调用点）。
#[test]
fn the_ui_syntax_channel_reports_wrapbuilder_with_a_non_builder_argument() {
    let reported = lines(
        "@Entry\n@Component\nstruct Index {\n  handler = wrapBuilder(1)\n\n  build() {\n    \
         Column() {\n    }\n  }\n}\n",
    );
    assert!(
        reported
            .iter()
            .any(|line| line.starts_with("ERROR 10905109 ")
                && line.ends_with("The wrapBuilder's parameter should be '@Builder' function.")),
        "{reported:?}"
    );
}

/// 解析失败的文件走早退路（`check_with_declarations` 的两份 view 都解析不了时），那条路
/// 也要带上这一批 —— 判据只用词法，与能不能解析无关。测的是早退路本身
/// （`early_diagnostics`），因为页面上再没有组件又没有 `@Entry` 时还会早退一次
/// （10905402 那条），拿 `lines()` 反而测不到这里。
#[test]
fn the_early_path_also_carries_ui_syntax_findings() {
    let reported = super::early_diagnostics(
        "ets/pages/Index.ets",
        "@Concurrent\nfunction computeTask(value: number): number {\n  return value * 2;\n\
         }\n\nconst handler = wrapBuilder(1);\n",
    );
    assert!(
        reported
            .iter()
            .any(|diagnostic| diagnostic.code == "10905109"),
        "{:?}",
        reported.iter().map(|d| d.code).collect::<Vec<_>>()
    );
}

/// 那 2 条要预览开关的码打不出来。`card` 已经有取值源（模块的 `[[module.forms]]`），但这里
/// 没有构建发布过任何卡页，所以卡页写法的三个码同样静默；`10906217` / `10906401` 的开关
/// 取不到值，一条都不该出现。
#[test]
fn ui_syntax_codes_that_need_project_config_stay_silent() {
    assert_eq!(super::UNWIRED_UI_SYNTAX_CODES.len(), 2);
    let source = "@Entry({ route: 'pages/Index' })\n@Component\nstruct Index {\n  \
                  @StorageLink('count') count: number = 0\n\n  build() {\n    Column() {\n      \
                  XComponent({ id: 'x', type: 'surface' })\n    }\n  }\n}\n";
    let reported = lines(source);
    for code in super::UNWIRED_UI_SYNTAX_CODES {
        assert!(
            !reported.iter().any(|line| line.contains(code)),
            "{code} leaked: {reported:?}"
        );
    }
}

/// `arkts_linter` 接进来的第一条证据：`{ new (): void }` 的
/// `10605015`（`arkts-no-ctor-signatures-type`）只由那条通路给出 —— 本文件里没有这个码的
/// 任何其它来源，出现了就只可能是 linter 给的。片段带着 `@Entry`/`@Component`：页面文件里
/// 既没有组件也没有 `@Entry` 时 `check_with_declarations` 会早退（10905402 那条），走不到
/// 接线的那一处。
#[test]
fn the_linter_channel_reports_a_rule_the_checker_lacks() {
    let reported = lines(
        "@Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n    }\n  }\n}\n\
         type Factory = { new (): void };\n",
    );
    assert!(
        reported
            .iter()
            .any(|line| line.starts_with("ERROR 10605015 ")
                && line.ends_with("(arkts-no-ctor-signatures-type)")),
        "{reported:?}"
    );
}

/// #34 的两半缺一不可：本文件里有匿名 `struct { … }`（`anonymous_struct_of`）**并且**
/// 该文件是模块 `main_pages.json` 配的页面（`FileModel::is_page`）。
///
/// 同一段源码、同一个模型，只有**诊断里的文件名**不同：`ets/pages/Index.ets` 报
/// 10905402，`ets/components/Child.ets` 不报。差别的唯一来源是 `hvolt.toml` 的
/// `[module] routes = ["pages/Index.ets"]` —— 不是路径里有没有 `pages/`（那个词在
/// `file.contains("/pages/")` 里判的是别名，这里判的是配置）。
#[test]
fn the_page_half_of_the_anonymous_struct_rule_is_the_module_config() {
    let root = std::env::temp_dir().join(format!("hvolt-a2-34-{}", std::process::id()));
    let module = root.join("entry/src");
    std::fs::create_dir_all(module.join("pages")).expect("mkdir pages");
    std::fs::create_dir_all(module.join("components")).expect("mkdir components");
    std::fs::write(
        module.join("hvolt.toml"),
        "[module]\nname = \"entry\"\nentry = \"EntryAbility.ets\"\n\
         device_types = [\"phone\"]\nroutes = [\"pages/Index.ets\"]\n",
    )
    .expect("write module config");
    let source = "@Component\nstruct {\n  build() {\n    Column() {}\n  }\n}\n";
    let program = crate::build::stage::program::ProgramModel::default();
    let pages_dir = module.join("pages");
    let components_dir = module.join("components");
    let on_page =
        crate::build::stage::program::FileModel::for_source(&program, Some(&pages_dir), source);
    let off_page = crate::build::stage::program::FileModel::for_source(
        &program,
        Some(&components_dir),
        source,
    );
    assert_eq!(
        on_page
            .pages()
            .expect("the module declares its pages")
            .pages()
            .collect::<Vec<_>>(),
        vec!["pages/Index"],
        "the set is the config's, normalized"
    );
    assert!(
        on_page.is_page("ets/pages/Index.ets"),
        "the file `routes` names is a page"
    );
    assert!(
        !off_page.is_page("ets/components/Child.ets"),
        "a file `routes` does not name is not a page"
    );
    let codes = |model: &crate::build::stage::program::FileModel<'_>, file: &str| {
        crate::build::stage::ets_checker::check_with_imports(file, source, model)
            .into_iter()
            .map(|diagnostic| diagnostic.code)
            .collect::<Vec<_>>()
    };
    let page_codes = codes(&on_page, "ets/pages/Index.ets");
    assert!(page_codes.contains(&"10905402"), "{page_codes:?}");
    let module_codes = codes(&off_page, "ets/components/Child.ets");
    assert!(
        !module_codes.contains(&"10905402"),
        "an anonymous struct in a file nobody configured is not a page: {module_codes:?}"
    );
    std::fs::remove_dir_all(&root).expect("cleanup");
}

/// 参考侧的 WARN 行不带码（`fixtures/func-expression` 的金标是 `WARN - …`），所以
/// linter 的 warning 也要搬成 `-`，否则同一个 fault 会「有码」和「无码」各打一行。
/// 两个 warning 规则都标了 unwired，所以口径直接测那个映射。
#[test]
fn a_linter_warning_is_printed_without_a_code() {
    let findings = crate::build::stage::arkts_linter::lint("class A { x!: number; }");
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].level.as_str(), "WARN");
    assert_eq!(findings[0].code, "10605134");
    assert_eq!(super::linter_finding_code(&findings[0]), "-");
}

/// 接线表是空的，而且不许悄悄长回来；同时锁住「改的是判据，不是在这里挡」：
/// linter 给出的位置就是参考侧打印的那一列（`in`，而不是表达式起点），
/// 以及 1.1 不产出的那四个码确实一条都不出来。
#[test]
fn the_linter_channel_does_not_suppress_anything() {
    use super::{linter_diagnostics, UNWIRED_LINTER_CODES};
    assert!(
        UNWIRED_LINTER_CODES.is_empty(),
        "nothing may be filtered on this channel: {UNWIRED_LINTER_CODES:?}"
    );
    let source = "let o = {}; if (\"a\" in o) {}";
    let program = crate::build::stage::program::ProgramModel::default();
    let model = crate::build::stage::program::FileModel::for_source(&program, None, source);
    let wired = linter_diagnostics("ets/pages/Index.ets", source, &model, false);
    let found = wired
        .iter()
        .find(|diagnostic| diagnostic.code == "10605066")
        .expect("the in operator comes through the wiring");
    assert_eq!(
        found.column,
        source.find("in").unwrap() + 1,
        "the linter must anchor on the `in` token, not on the expression"
    );
    // 1.1 的 faultsAttrs2 里没有 37/119/120/148 这四个 ref。
    for source in [
        "const r = /ab+c/gi;\n",
        "import \"mod\";\n",
        "import { default as d } from \"mod\";\n",
        "@Foo() class A {}\n",
    ] {
        assert_eq!(
            crate::build::stage::arkts_linter::lint(source),
            Vec::new(),
            "{source:?} still produces an ArkTS fault"
        );
    }
}

/// `Diagnostic::code` 要 `&'static str`，而 linter 的码在运行期算出来：表与规则表必须
/// 一一对上，否则那条规则在 ERROR 级别下会打成 `-`。
#[test]
fn every_linter_code_has_a_static_literal() {
    for rule in crate::build::stage::arkts_linter::implemented_rules() {
        let code = rule.code();
        assert_eq!(
            super::linter_code(&code),
            code,
            "missing literal for {code}"
        );
    }
}
// -- ② `10905308`（`forbiddenUseStateType`）----------------------------------------------

/// 一条码是否真从汇总路打出来（本步自带，`fix_wire_rules.py` 会再加一份别名）。
fn wired_codes_10905308(file: &str, source: &str) -> Vec<&'static str> {
    super::check_a_snippet(file, source)
        .into_iter()
        .map(|diagnostic| diagnostic.code)
        .collect()
}

/// `10905308` 真从汇总路打出来。判据在
/// `process_component_member::member_rules::forbidden_use_state_type_error`，接线在
/// `Checker::visit_property_definition`。`Scroller` 是那 24 个名字里的一员，`@State` 不在
/// `@Watch` / `@Require` 的短路里，所以必须报一条。
#[test]
fn a_forbidden_use_state_type_reaches_the_console_as_10905308() {
    let found = wired_codes_10905308(
        "ets/pages/Index.ets",
        "@Component\nstruct V {\n  @State scroller: Scroller = new Scroller()\n  build() {\n    Text('x')\n  }\n}\n",
    );
    assert!(
        found.contains(&"10905308"),
        "10905308 没从汇总路出来：{found:?}"
    );
}

/// 两个反例：
/// * 成员只挂 `@Watch('cb')` 时，参考侧在装饰器循环里全被短路，一条不报；
/// * `@State count: number` 的声明类型不是类型引用，`declared` 是 `None`，同样不报。
#[test]
fn a_watch_only_forbidden_type_and_a_plain_state_type_are_quiet() {
    let watch = wired_codes_10905308(
        "ets/pages/Index.ets",
        "@Component\nstruct V {\n  @Watch('cb') scroller: Scroller = new Scroller()\n  build() {\n    Text('x')\n  }\n}\n",
    );
    assert!(
        !watch.contains(&"10905308"),
        "只挂 @Watch 的成员不该报 10905308：{watch:?}"
    );
    let plain = wired_codes_10905308(
        "ets/pages/Index.ets",
        "@Component\nstruct V {\n  @State count: number = 0\n  build() {\n    Text('x')\n  }\n}\n",
    );
    assert!(
        !plain.contains(&"10905308"),
        "普通类型不该报 10905308：{plain:?}"
    );
}
// -- ① `validate_rules` 的 14 条码：每条一条真触发 ------------------------------------------

/// 一条码是否真从 `check_with_declarations` 那条汇总路打出来（而不是只在判据函数里成立）。
fn wired_codes(file: &str, source: &str) -> Vec<&'static str> {
    super::check_a_snippet(file, source)
        .into_iter()
        .map(|diagnostic| diagnostic.code)
        .collect()
}

fn assert_wired(file: &str, source: &str, code: &'static str) {
    let found = wired_codes(file, source);
    assert!(found.contains(&code), "{code} 没从汇总路出来：{found:?}");
}

/// `10905227` 与 `10905360` 各读一张表，两张都要发：`10905227` 读声明侧的键集
/// （`known_components`），`10905360` 读 JSON 侧（`style_accepts`：`Text` 带 `fontColor`，
/// 公共表带 `width`）。表没发布这两条判据永远为假。判完清空两张：两张都是 `thread_local!`，
/// 同一测试线程里留表会影响后面的用例（与 `publish_systemapi_tables` 同一个做法）。
fn with_component_tables(body: impl FnOnce()) {
    use std::collections::{HashMap, HashSet};
    crate::build::stage::program::install_components_for_test(super::ComponentTables::from_parts(
        HashMap::from([("Text".to_string(), HashSet::from(["fontColor".to_string()]))]),
        HashSet::from(["width".to_string()]),
        HashMap::new(),
        HashMap::new(),
    ));
    crate::build::stage::program::install_builtin_style_tables_for_test(
        super::BuiltinStyleTables::from_parts(
            HashMap::from([("Text".to_string(), HashSet::from(["fontColor".to_string()]))]),
            HashSet::from(["Text".to_string()]),
            HashSet::from(["width".to_string()]),
            HashSet::new(),
        ),
    );
    body();
    crate::build::stage::program::install_components_for_test(super::ComponentTables::from_parts(
        HashMap::new(),
        HashSet::new(),
        HashMap::new(),
        HashMap::new(),
    ));
    crate::build::stage::program::install_builtin_style_tables_for_test(
        super::BuiltinStyleTables::from_parts(
            HashMap::new(),
            HashSet::new(),
            HashSet::new(),
            HashSet::new(),
        ),
    );
}

/// `10905119` —— `checkDecoratorCount` @20386（V2 桶里重复）。锚在成员第一个装饰器的 `@`。
#[test]
fn a_repeated_v2_decorator_reaches_the_console_as_10905119() {
    assert_wired(
        "ets/pages/Index.ets",
        "@ComponentV2\nstruct V {\n  @Local @Param @Local value: number = 0\n}\n",
        "10905119",
    );
}

/// `10905122` —— `checkConcurrentDecorator` @15441。锚在 `@Concurrent` 的 `@`。
#[test]
fn a_concurrent_generator_reaches_the_console_as_10905122() {
    assert_wired(
        "ets/Concurrent.ets",
        "@Concurrent\nfunction* produce(): number {\n  return 1;\n}\n",
        "10905122",
    );
}

/// `10905230` —— `validateStruct` @14173（struct 没有组件装饰器）。锚是 struct 名标识符的
/// 原始 `pos`，所以列号落在名字前一个字符上。
#[test]
fn a_struct_without_a_component_decorator_reaches_the_console_as_10905230() {
    assert_wired(
        "ets/Plain.ets",
        "@Observed\nstruct Plain {\n  x: number = 0\n}\n",
        "10905230",
    );
}

/// `10905241` / `10905242` —— 同一个 `validateStruct` 趟里的两条，`@Reusable` 与
/// `@ReusableV2` 同挂时一起报。
#[test]
fn reusable_with_reusable_v2_reaches_the_console_as_10905242_and_10905241() {
    let found = wired_codes("ets/Card.ets", "@Reusable\n@ReusableV2\nstruct Card {\n}\n");
    assert!(found.contains(&"10905242"), "{found:?}");
    assert!(found.contains(&"10905241"), "{found:?}");
}

/// `10905227` —— struct 名与内建组件同名（`INNER_COMPONENT_NAMES`）。
#[test]
fn a_struct_named_after_a_builtin_component_reaches_the_console_as_10905227() {
    with_component_tables(|| {
        assert_wired("ets/Text.ets", "@Component\nstruct Text {\n}\n", "10905227");
    });
}

/// `10905250` —— `checkEnvDecorator` @59960，默认 `EnvStructRouting::Visitor`：
/// 只挂 `@Preview` 的 struct 带 `@Env` 要报；只挂 `@ComponentV2` 的不报（shipped 行为）。
#[test]
fn env_outside_a_component_struct_reaches_the_console_as_10905250() {
    assert_wired(
        "ets/Card.ets",
        "@Preview\nstruct Card {\n  @Env size: Size = new Size()\n}\n",
        "10905250",
    );
    let v2 = wired_codes(
        "ets/Card.ets",
        "@ComponentV2\nstruct Card {\n  @Env size: Size = new Size()\n}\n",
    );
    assert!(
        !v2.contains(&"10905250"),
        "@ComponentV2 在 shipped 路由下不报 10905250：{v2:?}"
    );
}

/// `10905340` —— `validType` @40975（`@Type` 装饰的不是成员变量）。
#[test]
fn type_on_a_method_reaches_the_console_as_10905340() {
    assert_wired(
        "ets/Model.ets",
        "class Model {\n  @Type(Item) value(): void {}\n}\n",
        "10905340",
    );
}

/// `10905341` —— `@Type` 用在 `@Observed` 的 class 里。
#[test]
fn type_in_an_observed_class_reaches_the_console_as_10905341() {
    assert_wired(
        "ets/Model.ets",
        "@Observed\nclass Model {\n  @Type(Item) value: Item = new Item()\n}\n",
        "10905341",
    );
}

/// `10905342` —— `@Type` 用在 `@Sendable` 的 class 里（`@Sendable` 那条先报）。
#[test]
fn type_in_a_sendable_class_reaches_the_console_as_10905342() {
    assert_wired(
        "ets/Model.ets",
        "@Sendable\nclass Model {\n  @Type(Item) value: Item = new Item()\n}\n",
        "10905342",
    );
}

/// `10905360` —— `validateFunction` @23849：`@Extend` 的函数名与内建属性同名，且函数体
/// 第一条语句就是调自己（`checkNameAttrCalled` @27672）。
#[test]
fn an_extend_function_reusing_an_attribute_name_reaches_the_console_as_10905360() {
    with_component_tables(|| {
        assert_wired(
            "ets/Extend.ets",
            "@Extend(Text)\nfunction fontColor(self: Text) {\n  self.fontColor(Color.Red)\n}\n",
            "10905360",
        );
    });
}

/// `checkComponentAttrs` 的三层逐层钉住（P2 分析 §2.2）：未发布的组件是「没有证据」
/// （`None`），JSON 里没有 `attrs` 键的组件**连公共表都不认**，而 `slide` 这种只活在
/// `TRANSITION_COMMON_ATTRS` 里的名字必须被认。
#[test]
fn style_accepts_follows_the_json_side_layers() {
    use std::collections::{HashMap, HashSet};
    crate::build::stage::program::install_builtin_style_tables_for_test(
        super::BuiltinStyleTables::from_parts(
            HashMap::from([
                ("Text".to_string(), HashSet::from(["fontColor".to_string()])),
                // 有 `attrs` 键但是空数组：JS 里是 truthy，所以四张公共表照认。
                ("Circle".to_string(), HashSet::new()),
                // 没有 `attrs` 键：参考侧一律 false（`Screen`/`MenuItemGroup` 等 9 个）。
                ("Swiper".to_string(), HashSet::new()),
            ]),
            HashSet::from(["Text".to_string(), "Circle".to_string()]),
            HashSet::from(["width".to_string()]),
            HashSet::new(),
        ),
    );
    assert_eq!(super::style_accepts("Text", "fontColor"), Some(true));
    assert_eq!(
        super::style_accepts("Text", "width"),
        Some(true),
        "COMMON_ATTRS 每个组件都认"
    );
    assert_eq!(
        super::style_accepts("Text", "slide"),
        Some(true),
        "TRANSITION_COMMON_ATTRS 只活在 JSON 侧"
    );
    assert_eq!(
        super::style_accepts("Circle", "width"),
        Some(true),
        "空数组的 attrs 仍然认公共表"
    );
    assert_eq!(
        super::style_accepts("Swiper", "width"),
        Some(false),
        "没有 attrs 键 → 连公共表都不认"
    );
    assert_eq!(
        super::style_accepts("Text", "singleLine"),
        Some(false),
        "声明侧独有的名字不进 JSON 侧"
    );
    assert_eq!(super::style_accepts("NotAComponent", "width"), None);
    crate::build::stage::program::install_builtin_style_tables_for_test(
        super::BuiltinStyleTables::from_parts(
            HashMap::new(),
            HashSet::new(),
            HashSet::new(),
            HashSet::new(),
        ),
    );
}

/// 新认出来的一类：`slide` 只在 `TRANSITION_COMMON_ATTRS` 里（`common.d.ts` 的
/// `CommonMethod` 没有它），所以拆表前 `@Extend(Text) function slide` 一条诊断都没有。
#[test]
fn an_extend_function_named_slide_reaches_the_console_as_10905360() {
    with_component_tables(|| {
        assert_wired(
            "ets/Extend.ets",
            "@Extend(Text)\nfunction slide(self: Text) {\n  self.slide(0, 0)\n}\n",
            "10905360",
        );
        // 这两行就是分界：声明侧不认 `slide`（`CommonMethod` 里没有它），JSON 侧的
        // `TRANSITION_COMMON_ATTRS` 认。拆表前判据读的是前者，所以这条永远为假。
        assert_eq!(super::component_accepts("Text", "slide"), Some(false));
        assert_eq!(super::style_accepts("Text", "slide"), Some(true));
    });
}

/// 反方向（拆表前是**红**的）：声明里有、JSON `attrs` 里没有的名字不能触发 `10905360`。
/// `singleLine` 就在那 3487 对里 —— 参考侧 `checkComponentAttrs("Text", "singleLine")` 为假。
#[test]
fn an_extend_function_named_after_a_declaration_only_attribute_is_not_10905360() {
    use std::collections::{HashMap, HashSet};
    crate::build::stage::program::install_components_for_test(super::ComponentTables::from_parts(
        HashMap::from([(
            "Text".to_string(),
            HashSet::from(["singleLine".to_string()]),
        )]),
        HashSet::new(),
        HashMap::new(),
        HashMap::new(),
    ));
    crate::build::stage::program::install_builtin_style_tables_for_test(
        super::BuiltinStyleTables::from_parts(
            HashMap::from([("Text".to_string(), HashSet::from(["fontColor".to_string()]))]),
            HashSet::from(["Text".to_string()]),
            HashSet::new(),
            HashSet::new(),
        ),
    );
    // 分界的另一半：两个函数对同一个名字给出相反的答案，而拆表前判据读的是
    // `component_accepts` —— 所以这条用例在拆表前是红的。
    assert_eq!(
        super::component_accepts("Text", "singleLine"),
        Some(true),
        "声明侧认 singleLine（拆表前的 10905360 就是从这里来的）"
    );
    assert_eq!(super::style_accepts("Text", "singleLine"), Some(false));
    let found = wired_codes(
        "ets/Extend.ets",
        "@Extend(Text)\nfunction singleLine(self: Text) {\n  self.singleLine()\n}\n",
    );
    assert!(
        !found.contains(&"10905360"),
        "声明侧独有的 singleLine 不该触发 10905360：{found:?}"
    );
    crate::build::stage::program::install_components_for_test(super::ComponentTables::from_parts(
        HashMap::new(),
        HashSet::new(),
        HashMap::new(),
        HashMap::new(),
    ));
    crate::build::stage::program::install_builtin_style_tables_for_test(
        super::BuiltinStyleTables::from_parts(
            HashMap::new(),
            HashSet::new(),
            HashSet::new(),
            HashSet::new(),
        ),
    );
}

/// `10905365` —— `checkMonitorDecoratorsArg` @38822：`@SyncMonitor` 的实参不是常量子面量。
#[test]
fn a_variable_sync_monitor_argument_reaches_the_console_as_10905365() {
    assert_wired(
        "ets/Model.ets",
        "@ObservedV2\nclass Model {\n  @SyncMonitor(this.count) count: number = 0\n}\n",
        "10905365",
    );
}

/// `10905367` —— `checkWildCard` @38297 / @38775：`.*` 不在字符串末尾。
#[test]
fn a_misplaced_wildcard_reaches_the_console_as_10905367() {
    assert_wired(
        "ets/Model.ets",
        "@ObservedV2\nclass Model {\n  @SyncMonitor('a.*.b') x: number = 0\n}\n",
        "10905367",
    );
}

/// `10905404` —— `validateEntryAndPreviewCount` @10972：页面里超过十个 `@Preview`。
/// 没有 `pos`，所以 `line`/`column` 都是 0（打印 `-:-`），这里只锁「打出来了」。
#[test]
fn eleven_previews_on_a_page_reach_the_console_as_10905404() {
    let mut source = String::new();
    for index in 0..11 {
        source.push_str(&format!("@Preview\nstruct Page{index} {{\n}}\n"));
    }
    assert_wired("ets/pages/Index.ets", &source, "10905404");
}

/// 第 15 条 `10905372` 标了 unwired：判据活着（真的产出一条），但不进汇总路。
/// 依据见 [`super::UNWIRED_VALIDATE_RULES_CODES`] 的注释（金标里 0 命中 + `transformLog`
/// 时序）。
#[test]
fn the_unwired_enable_wildcard_code_stays_out_of_the_console() {
    let source = "@ObservedV2\nclass Model {\n  @Monitor({enableWildcard: 1}) x: number = 0\n}\n";
    let judged =
        crate::build::stage::validate_rules::monitor_decorator_arguments(source, "ets/Model.ets");
    assert!(
        judged.iter().any(|finding| finding.code == "10905372"),
        "判据本身应该产出 10905372"
    );
    let found = wired_codes("ets/Model.ets", source);
    assert!(
        !found.contains(&"10905372"),
        "10905372 标了 unwired 却从汇总路出来了：{found:?}"
    );
}

// -- ② P5 的两条 `10905xxx`（判据在 `arkts_linter.rs`，这里接线）---------------------------

/// 一行不漏的 console 原文，用来锁码以外的锚与消息。
fn printed_lines(file: &str, source: &str) -> Vec<String> {
    super::check_a_snippet(file, source)
        .into_iter()
        .map(|diagnostic| diagnostic.line())
        .collect()
}

/// `10905251` —— `validateEnvType` @62397：`@Env` 属性的类型不在
/// `envAllowTypesAndArgs` 的 7 个名字（或其子类）里。锚是 `o.getStart()`，即 `@Env` 的 `@`
/// （3:3）；消息是参考侧那句逐字的 `envAllowTypesAndArgs` 列表。
///
/// 这条测的是**接线**：判据早就在 `arkts_linter.rs` 里活着，这里要的是它从
/// `check_with_declarations` 那条汇总路（`validate_ui_syntax_rules`）打出来。
#[test]
fn the_p5_env_type_criterion_reaches_the_console_as_10905251() {
    let output = printed_lines(
        "ets/Model.ets",
        "@ComponentV2\nstruct V {\n  @Env('a.b') size: Scroller = new Scroller()\n  \
build() {\n  }\n}\n",
    );
    assert!(
        output
            .iter()
            .any(|line| line.starts_with("ERROR 10905251 ets/Model.ets:3:3 ")
                && line.contains("can only decorate")
                && line.ends_with("classes or their child classes.")),
        "{output:?}"
    );
}

/// `10905366` —— `validateSyncMonitorArgExist` @39222 的 ERROR 臂：路径某一段走进了基本类型。
/// 锚是 `e.pos`，即实参的原始起点（`('count.size')` 的引号，4:16）——参考侧不跳过 trivia。
///
/// 与 `10905365` / `10905367` / `10905372` 同源（`checkMonitorDecorators`），但那三条在
/// `validate_rules.rs`，这条的判据在 `arkts_linter.rs`，由本文件的接线送出来。
#[test]
fn the_p5_sync_monitor_path_criterion_reaches_the_console_as_10905366() {
    let output = printed_lines(
        "ets/Model.ets",
        "@ComponentV2\nstruct V {\n  @Local count: number = 0\n  \
@SyncMonitor('count.size') onSize() {}\n}\n",
    );
    assert!(
        output.iter().any(
            |line| line.starts_with("ERROR 10905366 ets/Model.ets:4:16 ")
                && line.ends_with(
                    "'@SyncMonitor' cannot observe non-existent variables or non-state \
variables, except in wildcard-based monitoring scenarios."
                )
        ),
        "{output:?}"
    );
}

/// `check_with_declarations_tree` 只接受 `parse_errors == 0` 的视图，所以「这份源码走
/// 主路径还是落 `early_diagnostics`」就等于「`parse_errors` 是不是 0」。
fn parse_errors(source: &str) -> usize {
    let allocator = super::Allocator::default();
    let view = super::parser_view(source);
    super::Parser::new(
        &allocator,
        &view,
        super::SourceType::default().with_typescript(true),
    )
    .parse()
    .errors
    .len()
}

/// 同 [`parse_errors`]，但用第二份视图（`blank_all_bodies`）。
fn body_only_parse_errors(source: &str) -> usize {
    let allocator = super::Allocator::default();
    let view = super::parser_view_without_bodies(source);
    super::Parser::new(
        &allocator,
        &view,
        super::SourceType::default().with_typescript(true),
    )
    .parse()
    .errors
    .len()
}

/// 掩码认 build 体的判据：`build` 的 `)` 与体的 `{` 之间可以隔着一个返回类型。
///
/// 三种形态各一条 —— `build() {`、`build(): T {`、`build(): T | undefined {` —— 两份视图
/// 各判一次（`parser_view` 走 `blank_build_bodies`，`parser_view_without_bodies` 走
/// `blank_all_bodies`；改前两条都用「`{` 的前一个 token 是 `)`」认体，带返回类型的一条都
/// 认不出来）。
///
/// 判据是**解析错误数为 0**：这正是主路径的门槛，不为 0 就落 `early_diagnostics`。
/// `fixtures/ui-build-with-return` 改前就是因为这条在 6:13（byte 77）解析失败、只能靠
/// early 路径那条纯文本判据发 `10905210`。那条文本判据已于 2026-12-01 退役
/// （stage-retire 批），这条掩码判据是它的替代：该 fixture 现在走主路径，`10905210` 由
/// `checker/class_rules.rs:644` 的 `body.nodes > 1` 发出。
#[test]
fn a_build_body_is_masked_with_and_without_a_return_type() {
    const UNTYPED: &str =
        "@Entry\n@Component\nstruct Probe {\n  build() {\n    Column() {\n      Text(\"x\")\n    }\n  }\n}\n";
    const TYPED: &str = "@Entry\n@Component\nstruct Probe {\n  build(): number {\n    Column() {\n      Text(\"x\")\n    }\n    return 1;\n  }\n}\n";
    const UNION: &str = "@Entry\n@Component\nstruct Probe {\n  build(): Column | undefined {\n    Column() {\n      Text(\"x\")\n    }\n  }\n}\n";
    for source in [UNTYPED, TYPED, UNION] {
        assert_eq!(
            parse_errors(source),
            0,
            "blank_build_bodies 没认出 build 体：\n{source}"
        );
        assert_eq!(
            body_only_parse_errors(source),
            0,
            "blank_all_bodies 没认出 build 体：\n{source}"
        );
    }
}

/// 返回类型是对象类型字面量时，`{ a: number }` 的那个 `{` 是类型的一部分，体在它后面。
#[test]
fn an_object_type_return_type_keeps_the_body_after_it() {
    const SOURCE: &str = "@Entry\n@Component\nstruct Probe {\n  build(): { a: number } {\n    Column() {\n      Text(\"x\")\n    }\n  }\n}\n";
    assert_eq!(parse_errors(SOURCE), 0, "对象类型返回值的体没被认出");
    assert_eq!(
        body_only_parse_errors(SOURCE),
        0,
        "对象类型返回值的体没被认出"
    );
}

/// `function build(): T { … }` 是自由函数，不是组件的 UI 体：掩码不动它。
///
/// 抹掉它会把体内的诊断一起丢掉 —— `fixtures/ts-array-element` 的 3:30 就写在这样一个函数
/// 里（`function build(): number[]` 的 `const list: number[] = [1, "two"]`）。
#[test]
fn a_free_function_named_build_keeps_its_body() {
    const SOURCE: &str =
        "function build(): number[] {\n  const list: number[] = [1, \"two\"];\n  return list;\n}\n";
    let view = super::parser_view(SOURCE);
    assert!(
        view.contains("const list"),
        "自由函数 build 的体被抹掉了：\n{view}"
    );
}
