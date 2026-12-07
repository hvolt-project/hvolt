use super::super::literal::{LiteralValue, SkeletonLiteral};
use super::super::reader::{AbcFile, ClassItem};
use super::super::record::lower_record;
use super::super::string_table::{decode_mutf8, StringItem};
use super::super::writer::write_program;
use super::*;

use crate::aim::node as aim;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn span() -> crate::aim::span::AimSpan {
    crate::aim::span::AimSpan::new(0, 0)
}

fn aim_file(source: &str) -> aim::AimFile {
    // The same reading the build gives a staged text (`staged_text::lower`).
    crate::build::lower::staged_text::lower(source).expect("the test source must lower")
}

fn lower_source(source: &str) -> SkeletonProgram {
    lower_program(&aim_file(source)).expect("lowering succeeds")
}

fn class_named<'a>(program: &'a SkeletonProgram, name: &str) -> &'a SkeletonClass {
    program
        .classes
        .iter()
        .find(|class| class.name == name)
        .unwrap_or_else(|| panic!("no class {name} in {:?}", class_names(program)))
}

fn class_names(program: &SkeletonProgram) -> Vec<String> {
    program.classes.iter().map(|c| c.name.clone()).collect()
}

fn method_names(class: &SkeletonClass) -> Vec<String> {
    class.methods.iter().map(|m| m.name.clone()).collect()
}

fn field_names(class: &SkeletonClass) -> Vec<String> {
    class.fields.iter().map(|f| f.name.clone()).collect()
}

const SOURCE: &str = r#"
class Base {
    size: number = 0;
    flag: boolean = false;
    title: string = '';
}
class Derived extends Base {
    private secret = 1;
    constructor() {
        super();
    }
    get value(): number {
        return 1;
    }
    static make(): Derived {
        return new Derived();
    }
    plain(): void {}
}
function helper(a: number): string {
    return '';
}
const notAField = 1;
enum E { A }
interface Shape { area: number }
"#;

#[test]
fn a_file_lowers_to_one_class_per_declaration_plus_a_record() {
    let program = lower_source(SOURCE);
    assert_eq!(
        class_names(&program),
        vec![
            String::from("LBase;"),
            String::from("LDerived;"),
            format!("L&{UNNAMED_RECORD}&;"),
        ]
    );
}

#[test]
fn a_declared_super_class_is_resolved_and_a_foreign_one_is_dropped() {
    let program = lower_source(SOURCE);
    assert_eq!(
        class_named(&program, "LDerived;").super_name.as_deref(),
        Some("LBase;")
    );
    assert_eq!(class_named(&program, "LBase;").super_name, None);

    let foreign = lower_source("class Page extends ViewPU { render(): void {} }");
    assert_eq!(class_named(&foreign, "LPage;").super_name, None);
}

#[test]
fn fields_carry_a_primitive_encoding_and_a_reference_falls_back_to_any() {
    let program = lower_source(SOURCE);
    let base = class_named(&program, "LBase;");
    assert_eq!(field_names(base), vec!["size", "flag", "title"]);
    let codes: Vec<u8> = base.fields.iter().map(|f| f.type_code).collect();
    assert_eq!(codes, vec![TYPE_F64, TYPE_U1, TYPE_ANY]);
    assert_eq!(base.fields[0].access_flags, ACC_PUBLIC);

    let report = lower_program_for_record(&aim_file(SOURCE), UNNAMED_RECORD)
        .expect("lowering succeeds")
        .report;
    // `title: string` is the only reference-typed field; `secret` has no annotation.
    assert_eq!(report.reference_fields, 1);
    assert_eq!(report.classes, 2);
    assert_eq!(report.fields, 4);
}

#[test]
fn a_method_keeps_its_kind_in_its_name_and_flags() {
    let program = lower_source(SOURCE);
    let derived = class_named(&program, "LDerived;");
    assert_eq!(
        method_names(derived),
        vec!["<ctor>", "value", "make", "plain"]
    );
    assert_eq!(derived.methods[2].access_flags, ACC_PUBLIC | ACC_STATIC);
    let secret = derived
        .fields
        .iter()
        .find(|f| f.name == "secret")
        .expect("secret is a field");
    assert_eq!(secret.access_flags, ACC_PRIVATE);
}

#[test]
fn every_body_is_empty_and_an_abstract_member_has_no_code_tag() {
    let program = lower_source(SOURCE);
    let mut bodied = 0;
    for class in &program.classes {
        for member in &class.methods {
            let code = member
                .code
                .as_ref()
                .unwrap_or_else(|| panic!("{} has no body", member.name));
            assert_eq!(code.num_vregs, 0, "{} num_vregs", member.name);
            assert_eq!(code.num_args, 0, "{} num_args", member.name);
            assert_eq!(code.instructions.len(), 0, "{} code_size", member.name);
            assert!(code.tries.is_empty(), "{} tries", member.name);
            bodied += 1;
        }
    }
    assert_eq!(bodied, 5, "<ctor>, value, make, plain, helper");

    let abstract_member = lower_source("abstract class A { abstract go(): void; run(): void {} }");
    let class_a = class_named(&abstract_member, "LA;");
    assert_eq!(method_names(class_a), vec!["go", "run"]);
    assert!(class_a.methods[0].code.is_none());
    assert!(class_a.methods[1].code.is_some());
    assert_eq!(class_a.access_flags, ACC_PUBLIC | ACC_ABSTRACT);
}

#[test]
fn top_level_functions_land_on_the_record_class() {
    let program = lower_source(SOURCE);
    let record = class_named(&program, &format!("L&{UNNAMED_RECORD}&;"));
    assert_eq!(method_names(record), vec!["helper"]);
    assert!(record.fields.is_empty());

    // Without a top-level function there is no record class to emit.
    let plain = lower_source("class Only { run(): void {} }");
    assert_eq!(class_names(&plain), vec![String::from("LOnly;")]);
}

#[test]
fn exported_declarations_are_found_behind_the_export() {
    let program = lower_source(
            "export class Exported { run(): void {} }\nexport function go(): void {}\nexport default class Default {}\n",
        );
    assert_eq!(
        class_names(&program),
        vec![
            String::from("LExported;"),
            String::from("LDefault;"),
            format!("L&{UNNAMED_RECORD}&;"),
        ]
    );
    assert_eq!(
        method_names(class_named(&program, &format!("L&{UNNAMED_RECORD}&;"))),
        vec!["go"]
    );
}

#[test]
fn the_skipped_kinds_are_counted_not_silently_dropped() {
    let lowered = lower_program_for_record(&aim_file(SOURCE), UNNAMED_RECORD).expect("lowering");
    assert_eq!(lowered.report.skipped.get("variable-declaration"), Some(&1));
    assert_eq!(lowered.report.skipped.get("enum"), Some(&1));
    // `interface` is no longer counted here: it has no AIM node any more, so the front end
    // drops it before the backend sees it and there is no skip to record. The other two
    // kinds still arrive, so the counter itself is still covered.
}

#[test]
fn a_component_becomes_a_class_with_its_state_fields_and_protocol_members() {
    let component = aim::Component {
        name: String::from("Page"),
        protocol: aim::ComponentProtocol::V1,
        is_entry: true,
        is_dialog: false,
        is_reusable: false,
        declaration_offset: 0,
        decorators: Vec::new(),
        fields: vec![aim::StateField {
            type_name: None,
            name: String::from("count"),
            field_type: crate::aim::types::field_type_from_text("number"),
            decorators: Vec::new(),
            accessibility: Some(String::from("private")),
            is_readonly: false,
            is_optional: false,
            initial: None,
            key: None,
            key_span: None,
            backstore: None,
            accessor: None,
            span: span(),
        }],
        methods: Vec::new(),
        lifecycle: vec![aim::LifecycleMember {
            kind: aim::LifecycleKind::AboutToBeDeleted,
            body: Some(aim::Block {
                directives: Vec::new(),
                statements: Vec::new(),
                span: span(),
            }),
            span: span(),
        }],
        build: vec![aim::FrameItem::Frame(aim::Frame {
            view_class: String::from("Column"),
            construct_params: Vec::new(),
            page: None,
            line: 0,
            column: 0,
            param_generator: None,
            attributes: Vec::new(),
            reuse: None,
            children: Vec::new(),
            span: span(),
        })],
        span: span(),
    };
    let file = aim::AimFile {
        directives: Vec::new(),
        statements: Vec::new(),
        components: vec![component],
        comments: Vec::new(),
    };
    let lowered = lower_program_for_record(&file, "entry/src/main/ets/pages/Index")
        .expect("lowering succeeds");
    let component_class = class_named(&lowered.program, "LPage;");
    assert_eq!(field_names(component_class), vec!["count"]);
    assert_eq!(component_class.fields[0].type_code, TYPE_F64);
    assert_eq!(component_class.fields[0].access_flags, ACC_PRIVATE);
    assert_eq!(
        method_names(component_class),
        vec!["aboutToBeDeleted", "initialRender"]
    );
    // A component has no top-level function, so there is no record class beside it.
    assert_eq!(lowered.program.classes.len(), 1);
}

#[test]
fn a_duplicate_class_name_is_an_error_not_a_writer_failure() {
    let parsed = aim_file("class A { run(): void {} }");
    let statement = parsed.statements[0].clone();
    let file = aim::AimFile {
        directives: Vec::new(),
        statements: vec![statement.clone(), statement],
        components: Vec::new(),
        comments: Vec::new(),
    };
    let error = lower_program(&file).expect_err("two classes named A cannot both be written");
    assert_eq!(error, LowerError::DuplicateClass(String::from("LA;")));
    assert_eq!(
        error.to_string(),
        "two declarations lower to LA;",
        "the diagnostic names the descriptor"
    );
}

#[test]
fn written_bytes_read_back_and_pass_every_check() {
    for source in [
        SOURCE,
        "class Only { run(): void {} }",
        "function go(): void {}",
    ] {
        let program = lower_source(source);
        let bytes = write_program(&program).expect("the program is writable");
        let file = AbcFile::parse(&bytes).expect("the bytes parse");
        let invariants = file.verify();
        assert!(
            invariants.ok(),
            "{}: failed {:?}",
            source.lines().next().unwrap_or(""),
            invariants.failures()
        );
        assert_eq!(invariants.total_checks(), 25);
        assert_eq!(invariants.pass_count(), 25);
    }
}

// -----------------------------------------------------------------------------------
// The chain on the fixture corpus: `.ts` -> oxc -> AIM -> this module -> bytes, then a
// structural comparison against the `modules.abc` es2abc produced for the same page.
// -----------------------------------------------------------------------------------

/// One fixture that has both the transpiled page and the real `modules.abc`.
struct Fixture {
    name: String,
    /// The fixture directory itself, whose `project/src` holds every `.ets` of the module.
    case: PathBuf,
    ts: PathBuf,
    abc: PathBuf,
    /// `actual/actual.disasm`, when `ark_disasm` was run on the fixture.
    disasm: PathBuf,
    /// `<module>/src/main/ets/<path>`, derived from the fixture's own project tree.
    record: Option<String>,
}

fn fixtures() -> Vec<Fixture> {
    let Ok(entries) = fs::read_dir("fixtures") else {
        return Vec::new();
    };
    let mut cases: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    cases.sort();
    let mut out = Vec::new();
    for case in cases {
        let ts = case.join("actual.ts");
        let abc = case.join("actual/modules.abc");
        if !ts.is_file() || !abc.is_file() {
            continue;
        }
        let disasm = case.join("actual/actual.disasm");
        out.push(Fixture {
            name: case
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            case: case.clone(),
            record: record_of(&case),
            ts,
            abc,
            disasm,
        });
    }
    out
}

/// The module name from `project/src/hvolt.toml` (`[module] name = "entry"`).
fn module_name(manifest: &Path) -> Option<String> {
    let text = fs::read_to_string(manifest).ok()?;
    let mut in_module = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_module = line == "[module]";
            continue;
        }
        if !in_module {
            continue;
        }
        let Some(rest) = line.strip_prefix("name") else {
            continue;
        };
        let Some(value) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        return Some(value.trim().trim_matches('"').to_string());
    }
    None
}

/// The `.ets` whose stem matches the transpiled page, searched without following symlinks.
fn find_ets(dir: &Path, stem: &str) -> Option<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return None;
    };
    let mut found: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            if let Some(path) = find_ets(&path, stem) {
                found.push(path);
            }
        } else if path.extension().is_some_and(|extension| extension == "ets")
            && path
                .file_stem()
                .is_some_and(|candidate| candidate.to_string_lossy() == stem)
        {
            found.push(path);
        }
    }
    found.sort();
    found.into_iter().next()
}

/// The page a fixture transpiles: `actual/Index.ts` names `pages/Index.ets`.
fn page_stem(case: &Path) -> Option<String> {
    let Ok(entries) = fs::read_dir(case.join("actual")) else {
        return None;
    };
    let mut pages: Vec<String> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "ts"))
        .filter_map(|path| {
            let stem = path.file_stem()?.to_string_lossy().into_owned();
            (stem != "actual").then_some(stem)
        })
        .collect();
    pages.sort();
    pages.into_iter().next()
}

/// `record_name_from_ts` (`build/compile/abc_compile.rs`) is `<module>/src/main/ets/<path>`.
/// `aim` must not depend on `build`, so the rule is restated here and then *checked* against
/// the real abc's record table: a fixture whose record the abc does not contain is reported
/// as `record=absent` rather than assumed.
fn record_of(case: &Path) -> Option<String> {
    let stem = page_stem(case).unwrap_or_else(|| String::from("Index"));
    let source_root = case.join("project/src");
    let source = find_ets(&source_root, &stem)?;
    let module =
        module_name(&source_root.join("hvolt.toml")).unwrap_or_else(|| String::from("entry"));
    let relative = source.strip_prefix(&source_root).ok()?.with_extension("");
    Some(format!(
        "{module}/src/main/ets/{}",
        relative.to_string_lossy().replace('\\', "/")
    ))
}

/// Every `.ets` of the fixture's project, with the record name `record_name_from_ts`
/// would give it.
///
/// `es2abc` compiles a module, not a page: one `pandasm::Program` holds a record per source
/// file (`AsmEmitter::EmitPrograms`, `assembler/assembly-emitter.cpp:1371-1397`). The page
/// the reading pairs against is skipped here and takes its own staged position in the
/// caller's list instead of being pushed first.
///
/// The walk stages the whole directory, but the reference compiles only what its compile
/// roots reach: [`prune_unreached`] deletes the rest before the result is returned, the same
/// way production does before its merge.
fn project_sources(
    case: &Path,
    page_record: &str,
    page_text: &str,
) -> Vec<(String, String, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                walk(&path, out);
            } else if path
                .extension()
                .is_some_and(|ext| ext == "ets" || ext == "ts" || ext == "js")
            {
                out.push(path);
            }
        }
    }
    let source_root = case.join("project/src");
    if !source_root.is_dir() {
        return Vec::new();
    }
    let module =
        module_name(&source_root.join("hvolt.toml")).unwrap_or_else(|| String::from("entry"));
    let mut files = Vec::new();
    walk(&source_root, &mut files);
    files.sort();
    // The cross-file builder table the pre-pass needs: a `@Builder` declared in another file
    // is called like a component but is not declared in the calling file
    // (`build/ets_assemble.rs:1655`, `project_names` at `:3373`).
    let project_builders = crate::build::ets_assemble::project_names(&files);
    let mut out = Vec::new();
    for file in files {
        let Ok(relative) = file.strip_prefix(&source_root) else {
            continue;
        };
        let stem = relative
            .with_extension("")
            .to_string_lossy()
            .replace('\\', "/");
        // The staged path and the record this file is compiled under. A package source is
        // not a file of the module tree: the merge collects it from the package's own root
        // and writes it under the package's ohpm directory (`build/ets_assemble.rs:3963
        // stage_package`; `Package::staging_dir`, `build/deps/npm.rs:83`), and
        // `write_files_info` names its record from that root
        // (`build/compile/abc_compile.rs:511-547`): `&mylib/index&1.0.0`, not
        // `<module>/src/main/ets/oh_modules/mylib/index`. The walk here sees a package as a
        // project directory, so it has to put the file back where the merge would have it;
        // otherwise the package record's items are created ahead of the page's and every id
        // operand in the page's bodies ranks one or two too high. The record's `&<version>`
        // suffix is the writer's (`lower.rs` `record_descriptor` fixes it empty), so only the
        // package-relative path is passed; that difference never reaches a written body.
        let mut staged = format!("{module}/{stem}.ts");
        let mut record = format!("{module}/src/main/ets/{stem}");
        if let Some(rest) = stem.strip_prefix("oh_modules/") {
            if let Some((key, inside)) = package_inside(rest) {
                let package_dir = source_root.join("oh_modules").join(&key);
                // A package keeps its own root when the entry it declares is a file there:
                // that is `layout`'s declared-entry branch (`build/deps/npm.rs:845-872`),
                // which leaves `source_root = dir`. A layout this walk cannot name keeps the
                // module-tree form rather than guessing a root.
                if package_field(&package_dir, "main")
                    .and_then(|value| value.as_str().map(str::to_string))
                    .is_some_and(|main| package_dir.join(main).is_file())
                {
                    let flat = key.replace('/', "+");
                    // A path dependency's version is the one its declaration carries, `1.0.0`
                    // when it does not name one (`discover`, `build/deps/npm.rs:295-300`);
                    // the package's own manifest carries the same value here.
                    let version = package_field(&package_dir, "version")
                        .and_then(|value| value.as_str().map(str::to_string))
                        .unwrap_or_else(|| String::from("1.0.0"));
                    staged =
                        format!("oh_modules/.ohpm/{flat}@{version}/oh_modules/{key}/{inside}.ts");
                    record = format!("{key}/{inside}");
                }
            }
        }
        if record != page_record {
            let Some(text) = secondary_text(case, &module, &stem, &file, &project_builders) else {
                continue;
            };
            out.push((staged, text, record));
        }
    }
    prune_unreached(case, &module, page_record, page_text, &mut out);
    out
}

/// The package key and the package-relative path a file under `oh_modules/` belongs to.
///
/// A scoped package occupies two directory segments (`oh_modules/@scope/name/...`), a plain
/// one a single segment; the key keeps the slash because `Package::staging_dir` spells the
/// scope with `+` only in the ohpm directory name (`build/deps/npm.rs:83-101`).
fn package_inside(rest: &str) -> Option<(String, String)> {
    let (key, inside) = if rest.starts_with('@') {
        let mut parts = rest.splitn(3, '/');
        let scope = parts.next()?;
        let name = parts.next()?;
        (format!("{scope}/{name}"), parts.next()?)
    } else {
        let (key, inside) = rest.split_once('/')?;
        (key.to_string(), inside)
    };
    (!inside.is_empty()).then_some((key, inside.to_string()))
}

/// One top-level field of a package's `oh-package.json5`.
///
/// The production read is `oh_package_field` (`build/deps/npm.rs:738-752`): json5, because
/// DevEco writes comments and trailing commas into the manifest. That function is private, so
/// the rule is restated here; only `main` (which settles the package's source root in
/// `layout`, `build/deps/npm.rs:845-872`) and `version` (the record's `&<version>` suffix) are
/// read.
fn package_field(dir: &Path, field: &str) -> Option<serde_json::Value> {
    for name in ["oh-package.json5", "oh-package.json"] {
        let Ok(text) = fs::read_to_string(dir.join(name)) else {
            continue;
        };
        let Ok(value) = json5::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if let Some(found) = value.get(field) {
            return Some(found.clone());
        }
    }
    None
}

/// Drop the staged sources the reference's compile closure does not reach.
///
/// The reference compiles a module, not a directory. Its build deletes every staged tree
/// file the module's compile roots do not reach through the imports the lowering kept, and
/// only then merges: `build/ets_assemble.rs:5516 prune_unreached` (roots at `:5526-5546`,
/// edges from `build/ets_transform.rs:109 value_requests`; the reasoning is the comment at
/// `:3976-3979`). A file nothing loads therefore contributes no record to the reference abc,
/// while this reading's directory walk stages it and the whole-program lowering gives it one
/// (`fixtures/favorite-configuration`: 25 records against the reference's 23 because
/// `components/Home/FavoriteConfiguration.ets` copies the page and nothing imports it;
/// `fixtures/unused-source`: `pages/Unused.ets`).
///
/// The roots are the reference's: the page under test, the module's declared entry and route
/// files (`hvolt.toml` `[module] entry`/`routes`, the values production reads as
/// `module.entry_file`/`module.entries`), and the generated resource-table module the caller
/// stages itself. A route the project does not import is still a compile root; a page it
/// does not list is not.
fn prune_unreached(
    case: &Path,
    module: &str,
    page_record: &str,
    page_text: &str,
    out: &mut Vec<(String, String, String)>,
) {
    let page_rel = page_record
        .strip_prefix(&format!("{module}/src/main/ets/"))
        .unwrap_or(page_record);
    let resource_table = format!("{module}/build/default/generated/r/default/ResourceTable.ts");
    let mut staged: std::collections::BTreeMap<String, String> = out
        .iter()
        .map(|(path, text, _)| (path.clone(), text.clone()))
        .collect();
    let page_staged = format!("{module}/{page_rel}.ts");
    staged.insert(page_staged.clone(), page_text.to_string());
    staged.insert(resource_table.clone(), String::from("export {};\n"));
    let mut roots: Vec<String> = vec![page_staged, resource_table];
    let manifest =
        fs::read_to_string(case.join("project/src").join("hvolt.toml")).unwrap_or_default();
    for root in module_source_roots(&manifest) {
        roots.push(format!("{module}/{root}"));
    }
    let keys: BTreeSet<String> = staged.keys().cloned().collect();
    let mut reached: BTreeSet<String> = BTreeSet::new();
    let mut pending: Vec<String> = Vec::new();
    for root in roots {
        if keys.contains(&root) && reached.insert(root.clone()) {
            pending.push(root);
        }
    }
    while let Some(path) = pending.pop() {
        let Some(text) = staged.get(&path) else {
            continue;
        };
        for request in crate::build::ets_transform::value_requests(text) {
            let Some(next) = staged_request(&path, &request, &keys) else {
                continue;
            };
            if reached.insert(next.clone()) {
                pending.push(next);
            }
        }
    }
    out.retain(|(path, _, _)| reached.contains(path));
}

/// The staged stems `[module] entry` and `routes` name in `hvolt.toml`.
///
/// These are the compile roots production keeps for a module (`module.entry_file` and
/// `module.entries` at `build/ets_assemble.rs:5526-5546`); `pages/Index.ets` names the staged
/// file `pages/Index.ts`.
fn module_source_roots(manifest: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_module = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_module = line == "[module]";
            continue;
        }
        if !in_module {
            continue;
        }
        let value = ["entry", "routes"].iter().find_map(|key| {
            let rest = line.strip_prefix(*key)?.trim_start();
            rest.strip_prefix('=').map(|value| value.trim().to_string())
        });
        let Some(value) = value else {
            continue;
        };
        let items: Vec<&str> = if value.starts_with('[') {
            value
                .trim_matches(|c| c == '[' || c == ']')
                .split(',')
                .collect()
        } else {
            vec![value.as_str()]
        };
        for item in items {
            let item = item.trim().trim_matches(|c| c == '"' || c == '\'');
            if !item.is_empty() {
                out.push(staged_stem(item));
            }
        }
    }
    out
}

/// The staged file a request names: a project-relative path, the module url the lowering
/// rewrites it to, or a package the project ships under `oh_modules/`.
///
/// The production form is `build/ets_assemble.rs:5566 staged_target`. A package there is
/// staged under its own root, so the module walk never sees it; here the package sources sit
/// inside the project tree the walk covers, and the request that names one is what keeps it.
fn staged_request(from: &str, request: &str, staged: &BTreeSet<String>) -> Option<String> {
    let normalize = |path: &str| -> String {
        let mut parts: Vec<&str> = Vec::new();
        for component in path.split('/') {
            match component {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        parts.join("/")
    };
    let try_staged = |base: &str, relative: &str| -> Option<String> {
        let candidate = normalize(&format!("{base}/{relative}"));
        let without_extension = candidate
            .strip_suffix(".js")
            .or_else(|| candidate.strip_suffix(".ets"));
        [
            candidate.clone(),
            format!("{candidate}.ts"),
            format!("{candidate}.js"),
        ]
        .into_iter()
        .chain(without_extension.map(|stem| format!("{stem}.ts")))
        .find(|attempt| staged.contains(attempt))
    };
    if request.starts_with('.') {
        let base = from.rsplit_once('/').map(|(base, _)| base).unwrap_or("");
        return try_staged(base, request);
    }
    let module = from.split_once('/').map(|(module, _)| module).unwrap_or("");
    let body = match request.strip_prefix("@normalized:") {
        Some(tail) => {
            // `@normalized:N&&&<module>/src/main/ets/<path>&` is what the project's own
            // sources are rewritten to (`ets_assemble.rs:3258-3368`). The other forms name a
            // member/package that is staged outside this module tree.
            let path = tail.strip_prefix("N&&&")?;
            let path = path.split('&').next().unwrap_or_default();
            match path.strip_prefix(&format!("{module}/src/main/ets/")) {
                Some(relative) => return try_staged(module, relative),
                None => path,
            }
        }
        None => {
            if request.starts_with('@') {
                return None;
            }
            request
        }
    };
    let (package, relative) = match body.split_once('/') {
        Some((package, relative)) => (package, relative),
        None => (body, "index"),
    };
    let suffix = format!("/oh_modules/{package}/{relative}");
    staged
        .iter()
        .find(|path| {
            path.ends_with(&format!("{suffix}.ts")) || path.ends_with(&format!("{suffix}.js"))
        })
        .cloned()
}

/// One `[module] entry`/`routes` value as the staged stem it names, extension replaced with
/// the `.ts` every staged source carries.
fn staged_stem(path: &str) -> String {
    let path = path.trim_start_matches("./");
    let stem = [".ets", ".ts", ".js"]
        .iter()
        .find_map(|extension| path.strip_suffix(extension))
        .unwrap_or(path);
    format!("{stem}.ts")
}

/// The SDK kit configs the reference build expanded `@kit.*` imports with.
///
/// The reference pre-pass reads `<sdk>/.../ets-loader/kit_configs/@kit.*.json`
/// (`build/ets_assemble.rs:1295 sdk_kit_configs`, `build/lower/ets_transpile.rs:174
/// load_kit_configs`) and turns one `@kit.*` import into one statement per symbol
/// (`build/stage/process_import.rs:431 emit_import`): the symbol source becomes an
/// `@ohos:` request and `bindings` says whether the statement is a default or named import.
/// A fixture that kept no `<stem>.ts` twin is lowered here, so this table belongs to the
/// harness staging, not to the product. It is SDK data (the same three files the golden
/// `ets_transpile::tests::entry_ability_matches_reference_golden` pins), not a fixture
/// condition: `emit_import` drops a symbol the table lacks (the reference reports
/// `ETS2BUNDLE_EXTERNAL_IMPORT_NAME_NOT_EXPORTED_FROM_KIT` for one a kit does not export),
/// so every kit symbol the corpus imports from a secondary source has a row here.
///
/// The thread-local copies `load_kit_configs` also fills (`process_import.rs:84-100`) are
/// not set: only the `export ... from @kit.*` settlement reads them, and no secondary
/// source of the corpus outside a page re-exports a kit.
fn harness_kits(
) -> std::collections::BTreeMap<String, std::collections::BTreeMap<String, (String, String)>> {
    // (kit, kit symbol, SDK declaration the symbol comes from, exported binding). `default`
    // is a default import; any other value is the named export the symbol resolves to, which
    // can differ from the kit symbol (`KeyAction` is exported as `Action`). The rows are the
    // SDK kit config entries of the symbols this corpus imports; the corpus staging texts
    // show each expansion (`fixtures/kit-import/actual.ts`, `fixtures/kit-two-imports/actual.ts`,
    // the `@ohos:` lines beside the pages), and `emit_import` applies them
    // (`build/stage/process_import.rs:431`).
    let rows: [(&str, &str, &str, &str); 25] = [
        (
            "@kit.AbilityKit",
            "AbilityConstant",
            "@ohos.app.ability.AbilityConstant.d.ts",
            "default",
        ),
        (
            "@kit.AbilityKit",
            "UIAbility",
            "@ohos.app.ability.UIAbility.d.ts",
            "default",
        ),
        (
            "@kit.AbilityKit",
            "Want",
            "@ohos.app.ability.Want.d.ts",
            "default",
        ),
        (
            "@kit.AbilityKit",
            "ErrorCode",
            "@ohos.ability.errorCode.d.ts",
            "ErrorCode",
        ),
        (
            "@kit.AbilityKit",
            "Context",
            "@ohos.abilityAccessCtrl.d.ts",
            "Context",
        ),
        (
            "@kit.AbilityKit",
            "common",
            "@ohos.app.ability.common.d.ts",
            "default",
        ),
        (
            "@kit.AbilityKit",
            "launcherBundleManager",
            "@ohos.bundle.launcherBundleManager.d.ts",
            "default",
        ),
        (
            "@kit.ArkData",
            "uniformTypeDescriptor",
            "@ohos.data.uniformTypeDescriptor.d.ts",
            "default",
        ),
        ("@kit.ArkTS", "JSON", "@ohos.util.json.d.ts", "default"),
        ("@kit.ArkTS", "util", "@ohos.util.d.ts", "default"),
        (
            "@kit.ArkUI",
            "AppStorageV2",
            "@ohos.arkui.StateManagement.d.ts",
            "AppStorageV2",
        ),
        (
            "@kit.ArkUI",
            "LengthMetrics",
            "@ohos.arkui.node.d.ts",
            "LengthMetrics",
        ),
        (
            "@kit.ArkUI",
            "PersistenceV2",
            "@ohos.arkui.StateManagement.d.ts",
            "PersistenceV2",
        ),
        (
            "@kit.ArkUI",
            "SymbolGlyphModifier",
            "@ohos.arkui.modifier.d.ts",
            "SymbolGlyphModifier",
        ),
        ("@kit.ArkUI", "curves", "@ohos.curves.d.ts", "default"),
        ("@kit.ArkUI", "window", "@ohos.window.d.ts", "default"),
        (
            "@kit.ArkWeb",
            "webview",
            "@ohos.web.webview.d.ts",
            "default",
        ),
        (
            "@kit.BasicServicesKit",
            "BusinessError",
            "@ohos.base.d.ts",
            "BusinessError",
        ),
        (
            "@kit.CoreFileKit",
            "fileIo",
            "@ohos.file.fs.d.ts",
            "default",
        ),
        (
            "@kit.CoreFileKit",
            "fileUri",
            "@ohos.file.fileuri.d.ts",
            "default",
        ),
        (
            "@kit.CoreFileKit",
            "picker",
            "@ohos.file.picker.d.ts",
            "default",
        ),
        (
            "@kit.InputKit",
            "KeyCode",
            "@ohos.multimodalInput.keyCode.d.ts",
            "KeyCode",
        ),
        (
            "@kit.InputKit",
            "KeyAction",
            "@ohos.multimodalInput.touchEvent.d.ts",
            "Action",
        ),
        (
            "@kit.PerformanceAnalysisKit",
            "hilog",
            "@ohos.hilog.d.ts",
            "default",
        ),
        ("@kit.ShareKit", "Callback", "@ohos.base.d.ts", "Callback"),
    ];
    let mut kits: std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, (String, String)>,
    > = std::collections::BTreeMap::new();
    for (kit, symbol, source, binding) in rows {
        kits.entry(String::from(kit)).or_default().insert(
            String::from(symbol),
            (String::from(source), String::from(binding)),
        );
    }
    kits
}

/// The text `es2abc` consumed for one secondary source.
///
/// The reference build ran the pre-pass (`arkts-compose`, `abc_compile.rs:1-17`) before
/// `es2abc`, and the fixture keeps that output beside the page as `actual/<stem>.ts`. When a
/// fixture kept no twin, the project's own lowering pass is run here instead
/// (`build/ets_assemble.rs:2004-2059`): the component route for a file that declares a
/// component, the plain route otherwise. Both routes then take the module pass production
/// runs on every staged source (`build/ets_assemble.rs:2143`), see
/// [`staged_module_imports`].
fn secondary_text(
    case: &Path,
    module: &str,
    stem: &str,
    file: &Path,
    project_builders: &[String],
) -> Option<String> {
    let twin = case.join("actual").join(format!("{stem}.ts"));
    if twin.is_file() {
        return fs::read_to_string(&twin).ok();
    }
    let raw = fs::read_to_string(file).ok()?;
    if file.extension().is_none_or(|ext| ext != "ets") {
        return Some(raw);
    }
    if crate::build::lex::has_decorator(
        &raw,
        &["Component", "ComponentV2", "Entry", "CustomDialog"],
    ) {
        let bundle = bundle_name(case);
        let route = (!bundle.is_empty()).then_some(crate::build::lower::ets_transpile::RouteInfo {
            bundle: bundle.as_str(),
            module,
            page: stem,
            compile_har: false,
        });
        let opts = crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &[],
            project_builders,
            route,
        };
        return match crate::build::lower::ets_transpile::transpile(&raw, &opts) {
            Ok(transpiled) => Some(staged_module_imports(&raw, &transpiled.text())),
            Err(_) => Some(raw),
        };
    }
    let kits = harness_kits();
    match crate::build::lower::ets_plain::lower_to_aim(&raw, &kits) {
        Ok(plain) => Some(staged_module_imports(&raw, &plain.text())),
        Err(_) => Some(raw),
    }
}

/// The module pass production runs on a staged module source after the route decision: a
/// binding the file never reads is erased, and the surviving bindings split into the ones read
/// as values and the ones read only as types (`build/ets_assemble.rs:2143`; the pass itself is
/// `ets_transform::rewrite_imports`, `build/ets_transform.rs:958`).
///
/// The reference compiles the program *after* that pass, so its input carries no statement for
/// a binding the module never reads. A staged text that keeps one hands `es2abc` an import the
/// reference never saw, and the written record then keeps a request and a regular entry for it
/// (`fixtures/import-circular`: `circb` reads nothing from `./circa`, the reference's
/// `requests=[] regular=[]`; this reading staged `import { cyclicA } from "./circa";` and wrote
/// the request `@normalized:N&&&entry/src/main/ets/lib/circa&` plus the regular entry
/// `cyclicA->cyclicA@0`).
///
/// The request closure is the identity, exactly as the package-source call spells it
/// (`build/ets_assemble.rs:4092`): the module urls are resolved when the record is written
/// (`record.rs` `@normalized:...`), not in the staged text, and the reference twins beside a
/// fixture (`actual/<stem>.ts`) carry the unresolved relative specifier too. The type decision
/// degrades to the usage reading (`false`), the documented fallback for a target the fixture
/// tree does not resolve (`build/ets_transform.rs:1617-1627`).
fn staged_module_imports(source: &str, lowered: &str) -> String {
    crate::build::ets_transform::rewrite_imports(lowered, Some(source), &|_| None, &|_, _| false)
        .unwrap_or_else(|| lowered.to_string())
}

/// The `bundleName` the reference build registered a page's route footer with
/// (`actual/module.json`, `app.bundleName`).
fn bundle_name(case: &Path) -> String {
    let Ok(text) = fs::read_to_string(case.join("actual/module.json")) else {
        return String::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return String::new();
    };
    value
        .get("app")
        .and_then(|app| app.get("bundleName"))
        .and_then(|name| name.as_str())
        .unwrap_or_default()
        .to_string()
}

/// The source-level name inside an `es2abc` method name: `#~@0>#initialRender` ->
/// `initialRender`. Closures (`#*#`) and the module entry points (`func_main_0`) have none.
fn source_method_name(mangled: &str) -> Option<&str> {
    if mangled.contains('*') || mangled.starts_with('@') || mangled.starts_with("func_main") {
        return None;
    }
    let base = mangled.rsplit('#').next()?;
    if base.is_empty() || base.starts_with('@') || base.starts_with('^') {
        None
    } else {
        Some(base)
    }
}

fn descriptors(file: &AbcFile<'_>) -> Vec<String> {
    file.class_items()
        .map(|items| items.iter().map(ClassItem::name_str).collect())
        .unwrap_or_default()
}

fn class_of<'a>(items: &'a [ClassItem], name: &str) -> Option<&'a ClassItem> {
    items.iter().find(|item| item.name_str() == name)
}

fn name_at(buf: &[u8], offset: u32) -> Option<String> {
    let (item, _) = StringItem::parse(buf, offset as usize).ok()?;
    decode_mutf8(&item.data).ok()
}

fn field_names_of(buf: &[u8], item: &ClassItem) -> Vec<String> {
    item.name_offsets
        .iter()
        .take(item.num_fields as usize)
        .filter_map(|offset| name_at(buf, *offset))
        .collect()
}

fn method_names_of(buf: &[u8], item: &ClassItem) -> Vec<String> {
    item.name_offsets
        .iter()
        .skip(item.num_fields as usize)
        .filter_map(|offset| name_at(buf, *offset))
        .collect()
}

#[derive(Default)]
struct Totals {
    fixtures: usize,
    compared: usize,
    parse_skipped: usize,
    empty_programs: usize,
    write_failures: Vec<String>,
    unreadable_reference: usize,
    mine_classes: usize,
    real_classes: usize,
    class_matches: usize,
    record_derived: usize,
    record_present_both: usize,
    mine_fields: usize,
    real_fields: usize,
    mine_methods: usize,
    real_methods: usize,
    class_method_matches: usize,
    mine_code: usize,
    real_code: usize,
    mine_names: usize,
    real_names: usize,
    name_exact: usize,
    name_base_covered: usize,
    name_base_total: usize,
    real_field_names: usize,
    field_name_matches: usize,
    real_method_names: usize,
    records_emitted: usize,
    record_name_mismatch: usize,
    record_field_matches: usize,
    record_field_names: usize,
    record_methods: usize,
    record_method_exact: usize,
    /// The same criterion measured against the **record path's** output. This view files
    /// source names on purpose (it is the declaration-shaped debug view), so its own
    /// `record_method_exact` can never move; the product path is what mangles.
    record_method_exact_mangled: usize,
    record_method_bases: usize,
    record_method_base_any: usize,
    record_method_base_total: usize,
    version_equal: usize,
    header_fields_equal: usize,
    header_fields_total: usize,
    self_checks: usize,
    self_checks_total: usize,
    reference_fields: usize,
    bodies: usize,
}

#[test]
fn fixtures_go_from_typescript_to_abc_and_meet_the_reference() {
    let fixtures = fixtures();
    if fixtures.is_empty() {
        println!("BRIDGE no fixture has both actual.ts and actual/modules.abc -- skipped");
        return;
    }
    let mut totals = Totals {
        fixtures: fixtures.len(),
        ..Totals::default()
    };

    for fixture in &fixtures {
        let Ok(source) = fs::read_to_string(&fixture.ts) else {
            continue;
        };
        let Some(aim_file) = crate::build::lower::staged_text::lower(&source) else {
            totals.parse_skipped += 1;
            continue;
        };

        let record = fixture
            .record
            .clone()
            .unwrap_or_else(|| String::from(UNNAMED_RECORD));
        let lowered = match lower_program_for_record(&aim_file, &record) {
            Ok(lowered) => lowered,
            Err(error) => {
                totals
                    .write_failures
                    .push(format!("{}: lower: {error}", fixture.name));
                continue;
            }
        };
        totals.reference_fields += lowered.report.reference_fields;
        totals.bodies += lowered.report.bodies;
        if lowered.program.classes.is_empty() {
            totals.empty_programs += 1;
            continue;
        }
        let bytes = match write_program(&lowered.program) {
            Ok(bytes) => bytes,
            Err(error) => {
                totals
                    .write_failures
                    .push(format!("{}: write: {error}", fixture.name));
                continue;
            }
        };
        let mine = AbcFile::parse(&bytes).expect("the writer's own bytes parse");
        let invariants = mine.verify();
        totals.self_checks += invariants.pass_count();
        totals.self_checks_total += invariants.total_checks();
        // A file with no field and no method name has nothing to re-encode, and the reader
        // reports `strings_reencode` as failed for that empty set rather than as vacuous.
        let name_less = mine.name_strings().unwrap_or_default().is_empty();
        let unexpected: Vec<String> = invariants
            .failures()
            .into_iter()
            .filter(|check| !(name_less && check == "strings_reencode"))
            .collect();
        assert!(
            unexpected.is_empty(),
            "{}: own output fails {unexpected:?}",
            fixture.name
        );

        let real_bytes = fs::read(&fixture.abc).expect("read the reference abc");
        let Ok(real) = AbcFile::parse(&real_bytes) else {
            totals.unreadable_reference += 1;
            continue;
        };

        // --- classes ---
        let mine_names = descriptors(&mine);
        let real_names = descriptors(&real);
        let matched: Vec<&String> = mine_names
            .iter()
            .filter(|name| real_names.contains(name))
            .collect();
        totals.mine_classes += mine_names.len();
        totals.real_classes += real_names.len();
        totals.class_matches += matched.len();

        let record_descriptor = record_descriptor(&record);
        let record_in_mine = mine_names.contains(&record_descriptor);
        let record_in_real = real_names.contains(&record_descriptor);
        let record_in_both = record_in_mine && record_in_real;
        if fixture.record.is_some() {
            totals.record_derived += 1;
        }
        if record_in_mine {
            totals.records_emitted += 1;
            if record_in_real {
                totals.record_present_both += 1;
            }
        }
        if !record_in_mine && mine_names.iter().any(|name| name.starts_with("L&")) {
            totals.record_name_mismatch += 1;
        }

        // --- fields and methods ---
        let mine_items = mine.class_items().unwrap_or_default();
        let real_items = real.class_items().unwrap_or_default();
        let mine_fields_total: usize = mine_items.iter().map(|i| i.num_fields as usize).sum();
        let real_fields_total: usize = real_items.iter().map(|i| i.num_fields as usize).sum();
        let mine_methods_total: usize = mine_items.iter().map(|i| i.num_methods as usize).sum();
        let real_methods_total: usize = real_items.iter().map(|i| i.num_methods as usize).sum();
        totals.mine_fields += mine_fields_total;
        totals.real_fields += real_fields_total;
        totals.mine_methods += mine_methods_total;
        totals.real_methods += real_methods_total;

        let mut class_method_matches = 0usize;
        for name in &matched {
            if let (Some(mine_item), Some(real_item)) = (
                class_of(&mine_items, name.as_str()),
                class_of(&real_items, name.as_str()),
            ) {
                let mine_methods: BTreeSet<String> =
                    method_names_of(mine.buf, mine_item).into_iter().collect();
                let real_methods: BTreeSet<String> =
                    method_names_of(real.buf, real_item).into_iter().collect();
                class_method_matches += mine_methods.intersection(&real_methods).count();
            }
        }
        totals.class_method_matches += class_method_matches;

        // Method names by their source-level base: `es2abc` mangles, this batch does not.
        let mine_method_set: BTreeSet<String> = mine_items
            .iter()
            .flat_map(|item| method_names_of(mine.buf, item))
            .collect();
        let real_bases: BTreeSet<String> = real_items
            .iter()
            .flat_map(|item| method_names_of(real.buf, item))
            .filter_map(|name| source_method_name(&name).map(str::to_string))
            .collect();
        let base_matches = real_bases
            .iter()
            .filter(|base| mine_method_set.contains(base.as_str()))
            .count();

        // --- code items: one empty body per method that has one ---
        let mine_code = mine
            .method_items()
            .map(|items| items.iter().filter(|method| method.has_code()).count())
            .unwrap_or_default();
        let real_code = real
            .method_items()
            .map(|items| items.iter().filter(|method| method.has_code()).count())
            .unwrap_or_default();
        totals.mine_code += mine_code;
        totals.real_code += real_code;

        // --- string table: every name the reference needs ---
        let mine_name_set: BTreeSet<String> = mine
            .name_strings()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let real_name_set: BTreeSet<String> = real
            .name_strings()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let exact = real_name_set
            .iter()
            .filter(|name| mine_name_set.contains(*name))
            .count();
        // The reference mangles a method name (`#~@0>#initialRender`), so an exact match is
        // impossible this batch; the source-level base is what can be compared.
        let real_method_names: Vec<String> = real_items
            .iter()
            .flat_map(|item| method_names_of(real.buf, item))
            .collect();
        let real_field_names: Vec<String> = real_items
            .iter()
            .flat_map(|item| field_names_of(real.buf, item))
            .collect();
        let real_bases_from_names: BTreeSet<String> = real_method_names
            .iter()
            .filter_map(|name| source_method_name(name).map(str::to_string))
            .collect();
        let base_covered = real_bases_from_names
            .iter()
            .filter(|base| mine_name_set.contains(base.as_str()))
            .count();
        let field_name_matches = real_field_names
            .iter()
            .filter(|name| mine_name_set.contains(name.as_str()))
            .count();
        totals.mine_names += mine_name_set.len();
        totals.real_names += real_name_set.len();
        totals.name_exact += exact;
        totals.name_base_covered += base_covered;
        totals.name_base_total += real_bases_from_names.len();
        totals.real_field_names += real_field_names.len();
        totals.field_name_matches += field_name_matches;
        totals.real_method_names += real_method_names.len();

        // --- header ---
        let version_equal = mine.header.version == real.header.version;
        if version_equal {
            totals.version_equal += 1;
        }
        let header_checks = [
            mine.header.class_idx_off == real.header.class_idx_off,
            version_equal,
            mine.header.num_indexes == real.header.num_indexes,
            mine.region.field_proto_is_sentinel() == real.region.field_proto_is_sentinel(),
            mine.header.num_literalarrays == real.header.num_literalarrays,
            mine.alignment_ok() == real.alignment_ok(),
        ];
        let header_equal = header_checks.iter().filter(|ok| **ok).count();
        totals.header_fields_equal += header_equal;
        totals.header_fields_total += header_checks.len();

        // The record class is the only item that can exist on both sides, so the per-class
        // rows of the report are measured on it.
        let (record_fields, record_methods) = match (
            class_of(&mine_items, &record_descriptor),
            class_of(&real_items, &record_descriptor),
        ) {
            (Some(mine_item), Some(real_item)) => {
                let mine_field_names = field_names_of(mine.buf, mine_item);
                let real_field_names = field_names_of(real.buf, real_item);
                let mine_method_names: BTreeSet<String> =
                    method_names_of(mine.buf, mine_item).into_iter().collect();
                let real_method_names = method_names_of(real.buf, real_item);
                let real_method_bases: BTreeSet<String> = real_method_names
                    .iter()
                    .filter_map(|name| source_method_name(name).map(str::to_string))
                    .collect();
                let exact = real_method_names
                    .iter()
                    .filter(|name| mine_method_names.contains(name.as_str()))
                    .count();
                let base = real_method_bases
                    .iter()
                    .filter(|base| mine_method_names.contains(base.as_str()))
                    .count();
                // The same names, ignoring which class holds them: the reference flattens
                // a class's methods onto the record, this batch keeps them on the class.
                let base_any = real_method_bases
                    .iter()
                    .filter(|base| mine_method_set.contains(base.as_str()))
                    .count();
                totals.record_field_matches += real_field_names
                    .iter()
                    .filter(|name| mine_field_names.contains(name))
                    .count();
                totals.record_field_names += real_field_names.len();
                totals.record_method_exact += exact;
                // The product path, on this view's own fixture subset and denominator.
                if let Ok(product) = lower_record(&aim_file, &record) {
                    if let Ok(product_bytes) = write_program(&product.program) {
                        if let Ok(product_file) = AbcFile::parse(&product_bytes) {
                            if let Ok(product_items) = product_file.class_items() {
                                if let Some(item) = class_of(&product_items, &record_descriptor) {
                                    let filed: BTreeSet<String> =
                                        method_names_of(product_file.buf, item)
                                            .into_iter()
                                            .collect();
                                    totals.record_method_exact_mangled += real_method_names
                                        .iter()
                                        .filter(|name| filed.contains(name.as_str()))
                                        .count();
                                }
                            }
                        }
                    }
                }
                totals.record_method_bases += base;
                totals.record_method_base_any += base_any;
                totals.record_method_base_total += real_method_bases.len();
                totals.record_methods += real_method_names.len();
                (
                    format!(
                        "{}/{}",
                        real_field_names
                            .iter()
                            .filter(|name| mine_field_names.contains(name))
                            .count(),
                        real_field_names.len()
                    ),
                    format!(
                        "{exact}/{} base {base}/{} any {base_any}/{}",
                        real_method_names.len(),
                        real_method_bases.len(),
                        real_method_bases.len()
                    ),
                )
            }
            _ => (String::from("-"), String::from("-")),
        };

        totals.compared += 1;
        println!(
            "BRIDGE {} | cls mine={} real={} both={} | rec mine={}/real={}/both={} \
                 name={} | fld mine={} real={} | fld@rec={} | fldname={}/{} | \
                 mth mine={} real={} same={} | mthbase={}/{} | mth@rec={} | code mine={} real={} | \
                 names exact={}/{} | hdr={}/{} ver={} | self={}/{}",
            fixture.name,
            mine_names.len(),
            real_names.len(),
            matched.len(),
            record_in_mine,
            record_in_real,
            record_in_both,
            fixture.record.as_deref().unwrap_or("-"),
            mine_fields_total,
            real_fields_total,
            record_fields,
            field_name_matches,
            real_field_names.len(),
            mine_methods_total,
            real_methods_total,
            class_method_matches,
            base_matches,
            real_bases.len(),
            record_methods,
            mine_code,
            real_code,
            exact,
            real_name_set.len(),
            header_equal,
            header_checks.len(),
            version_equal,
            invariants.pass_count(),
            invariants.total_checks(),
        );
    }

    println!(
        "BRIDGE TOTAL fixtures={} compared={} parse_skipped={} empty={} write_failures={} \
             reference_unreadable={}",
        totals.fixtures,
        totals.compared,
        totals.parse_skipped,
        totals.empty_programs,
        totals.write_failures.len(),
        totals.unreadable_reference
    );
    println!(
        "BRIDGE STRUCT classes mine={} real={} both={} | fields mine={} real={} | \
             methods mine={} real={} (reference method items={}) | \
             same-class-name-matches={} | code mine={} real={}",
        totals.mine_classes,
        totals.real_classes,
        totals.class_matches,
        totals.mine_fields,
        totals.real_fields,
        totals.mine_methods,
        totals.real_methods,
        totals.real_method_names,
        totals.class_method_matches,
        totals.mine_code,
        totals.real_code
    );
    println!(
        "BRIDGE STRUCT record-derived={} emitted={} matches-reference={} name-mismatch={} | \
             field-names={}/{} | method-base={}/{} | names-exact={}/{} | \
             header={}/{} version-equal={} | self-checks={}/{}",
        totals.record_derived,
        totals.records_emitted,
        totals.record_present_both,
        totals.record_name_mismatch,
        totals.field_name_matches,
        totals.real_field_names,
        totals.name_base_covered,
        totals.name_base_total,
        totals.name_exact,
        totals.real_names,
        totals.header_fields_equal,
        totals.header_fields_total,
        totals.version_equal,
        totals.self_checks,
        totals.self_checks_total
    );
    println!(
        "BRIDGE STRUCT lowered: fields={} methods={} bodies={} reference-fields-written-as-any={}",
        totals.mine_fields, totals.mine_methods, totals.bodies, totals.reference_fields
    );
    println!(
        "BRIDGE STRUCT record-class: field-names={}/{} method-exact={}/{} \
             method-exact-mangled={}/{} method-base-on-the-record={}/{} \
             method-base-anywhere={}/{}",
        totals.record_field_matches,
        totals.record_field_names,
        totals.record_method_exact,
        totals.record_methods,
        totals.record_method_exact_mangled,
        totals.record_methods,
        totals.record_method_bases,
        totals.record_method_base_total,
        totals.record_method_base_any,
        totals.record_method_base_total
    );
    for failure in &totals.write_failures {
        println!("BRIDGE FAILURE {failure}");
    }

    // The corpus is committed, so a checkout that has fixtures must exercise the chain.
    assert!(
        totals.compared >= 20,
        "only {} fixtures reached the comparison",
        totals.compared
    );
    assert!(
        totals.write_failures.is_empty(),
        "{} fixture(s) could not be lowered and written",
        totals.write_failures.len()
    );
    assert_eq!(
        totals.self_checks, totals.self_checks_total,
        "the writer's own output must pass every check"
    );
}
/// The record model's reconciliation: one class item per fixture, the six fixed fields,
/// and the two literal arrays read back from the reference and from our own product.
///
/// The numbers this prints are the batch's judgement input (`AIM2ABC-RECORD.md` §5).
#[derive(Default)]
struct RecordTotals {
    fixtures: usize,
    source_read: usize,
    parse_skipped: usize,
    lowered: usize,
    write_failures: Vec<String>,
    unreadable_reference: usize,
    /// Our program has **exactly one** class item -- the record criterion.
    one_class: usize,
    /// That class is the record descriptor for the fixture.
    record_descriptor: usize,
    /// The reference has a record with the same descriptor.
    reference_record: usize,
    /// Our six field names equal the reference's, in order.
    six_field_names: usize,
    /// Field types are `u8` ×4 then `u32` ×2, i.e. class-region indexes 0 and 1.
    field_types: usize,
    /// The four flags are `Int(0)` and agree with the reference.
    flag_values: usize,
    /// `scopeNames` decodes to the same strings, in order.
    scope_names: usize,
    /// The module record decodes to the same structure.
    module_record: usize,
    /// Per-section agreement, so a partial match says which section it lost.
    module_requests: usize,
    module_regular: usize,
    module_namespace: usize,
    module_local_exports: usize,
    module_indirect: usize,
    module_star: usize,
    /// Entries the reference's `scopeNames` has and ours does not.
    scope_names_missing: usize,
    scope_names_extra: usize,
    /// Fixtures whose `scopeNames` differ only by entries we add.
    scope_extras_only: usize,
    /// Fixtures whose `scopeNames` differ only by entries we miss.
    scope_missing_only: usize,
    /// Fixtures whose `scopeNames` differ in both directions.
    scope_mismatch_both: usize,
    /// Extra entries that are a module-level function or class name in the source: the
    /// reference dropped them (its own dead-code elimination), we keep every declaration.
    scope_extra_declared: usize,
    /// Missing entries that name no declaration in the source: the product synthesised
    /// them (`forEachItemGenFunction`, `builder`, `paramsLambda`).
    scope_missing_synthesised: usize,
    self_checks: usize,
    self_checks_total: usize,
    literal_checks: usize,
    literal_checks_total: usize,
    flattened_collisions: usize,
    methods: usize,
    /// The reference record's own method names (mangled form): the denominator of the
    /// main criterion.
    method_names_reference: usize,
    /// How many of those our record files under exactly the same name.
    method_names_exact: usize,
    /// Method items our record carries.
    method_names_mine: usize,
    /// Flattened methods whose mangled name repeats (must be 0).
    mangled_collisions: usize,
    /// `mangle` names minus flattened methods, per fixture; non-zero is a walk mismatch.
    mangle_mismatch: usize,
    /// Class buffers we emitted, and how many of them equal the reference's value for value.
    class_buffers: usize,
    class_buffers_matched: usize,
    /// Our buffers in fixtures that carry a `actual.disasm`: the honest denominator.
    class_buffers_compared: usize,
    /// Buffers whose class the reference's dump does not name at all.
    class_buffers_missing: usize,
    /// Buffers that exist on both sides and disagree value for value.
    class_buffers_differ: usize,
    /// The reference's class buffers that exist but had no counterpart on our side.
    class_buffers_reference: usize,
}

/// Our class buffers as `(class name, normalised value list)`, in literal-array order.
fn our_class_buffers(lowered: &Lowered) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    // `class_buffer_names` is the record's **allocation** order and `program.class_buffers`
    // is the matching literal index of each buffer: the literal region between the module
    // record and the class buffers holds the bodies' entry-env scope-info arrays, so a fixed
    // `.skip(2)` would read a scope-info literal as a buffer.
    for (name, &literal_index) in lowered
        .report
        .class_buffer_names
        .iter()
        .zip(lowered.program.class_buffers.iter())
    {
        let literal = &lowered.program.literals[literal_index];
        let SkeletonLiteral::Tagged(array) = literal else {
            continue;
        };
        let mut values = Vec::with_capacity(array.values.len());
        for value in &array.values {
            values.push(match value {
                LiteralValue::Str(text) => format!("s:{text}"),
                LiteralValue::Method(method) => format!("m:{method}"),
                LiteralValue::MethodAffiliate(index) => format!("a:{index}"),
                LiteralValue::Integer(number) => format!("i:{number}"),
                LiteralValue::Bool(flag) => format!("b:{flag}"),
                // A class buffer carries no `NULLVALUE` in this corpus; the token is
                // spelled so it can never be mistaken for one of the reference's own.
                LiteralValue::Null => String::from("n:null"),
                // `ark_disasm` prints a double literal as `f64:<value>`; the token keeps
                // that spelling so the two sides are compared value for value.
                LiteralValue::Double(bits) => format!("f:{}", f64::from_bits(*bits)),
                // `ark_disasm` prints the sendable class buffer's reference as
                // `lit_offset:0x…`; the token carries the target literal index instead.
                LiteralValue::LiteralArrayRef(index) => format!("la:{index}"),
            });
        }
        out.push((name.clone(), values));
    }
    out
}

/// The class buffers `ark_disasm` printed, keyed by class name.
///
/// The `LITERALS` table itself is printed in **id** order, not offset order, so nothing here
/// reads it: `defineclasswithbuffer` prints its literal array inline (`{ 22 [ … ] }`), which
/// is the array by content and needs no offset at all.
fn reference_class_buffers(disasm: &std::path::Path) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    let Ok(text) = fs::read_to_string(disasm) else {
        return out;
    };
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("defineclasswithbuffer ") else {
            continue;
        };
        let Some((_, after)) = rest.split_once("=#") else {
            continue;
        };
        let Some((name, after)) = after.split_once(":(") else {
            continue;
        };
        let Some((_, after)) = after.split_once("), {") else {
            continue;
        };
        let Some((body, _)) = after.split_once("]}") else {
            continue;
        };
        let Some((_, body)) = body.split_once('[') else {
            continue;
        };
        let mut values = Vec::new();
        for item in body.split(", ") {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            if let Some(text) = item.strip_prefix("string:\"") {
                values.push(format!("s:{}", text.trim_end_matches('"')));
            } else if let Some(method) = item
                .strip_prefix("method:")
                .or_else(|| item.strip_prefix("getter:"))
                .or_else(|| item.strip_prefix("setter:"))
            {
                values.push(format!("m:{method}"));
            } else if let Some(index) = item.strip_prefix("method_affiliate:") {
                values.push(format!("a:{index}"));
            } else if let Some(number) = item.strip_prefix("i32:") {
                values.push(format!("i:{number}"));
            } else if let Some(number) = item.strip_prefix("f64:") {
                values.push(format!("f:{number}"));
            } else if let Some(flag) = item.strip_prefix("bool:") {
                values.push(format!("b:{flag}"));
            } else if let Some(number) = item.strip_prefix("u8:") {
                values.push(format!("i:{number}"));
            } else {
                values.push(format!("?{item}"));
            }
        }
        out.insert(String::from(name), values);
    }
    out
}

/// Every name the file declares, at any level: used to tell an entry the reference
/// *dropped* from one the reference *invented*.
fn declared_names(file: &aim::AimFile) -> BTreeSet<String> {
    fn walk(statements: &[aim::Statement], out: &mut BTreeSet<String>) {
        for statement in statements {
            match statement {
                aim::Statement::Declaration(declaration) => walk_declaration(declaration, out),
                aim::Statement::ModuleDeclaration(module) => match module {
                    aim::ModuleDeclaration::ExportNamed(export) => {
                        if let Some(declaration) = &export.declaration {
                            walk_declaration(declaration, out);
                        }
                        for (local, exported) in &export.specifiers {
                            out.insert(local.clone());
                            out.insert(exported.clone());
                        }
                    }
                    aim::ModuleDeclaration::ExportDefault(export) => match &export.declaration {
                        aim::ExportDefaultDeclarationKind::Class(class) => {
                            out.insert(class.name.clone());
                        }
                        aim::ExportDefaultDeclarationKind::Function(function) => {
                            out.insert(function.name.clone());
                        }
                        _ => {}
                    },
                    aim::ModuleDeclaration::Import(import) => {
                        for specifier in &import.specifiers {
                            match specifier {
                                aim::ImportSpecifier::Named { local, .. }
                                | aim::ImportSpecifier::Default { local, .. }
                                | aim::ImportSpecifier::Namespace { local, .. } => {
                                    out.insert(local.clone());
                                }
                            }
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    fn walk_declaration(declaration: &aim::Declaration, out: &mut BTreeSet<String>) {
        match declaration {
            aim::Declaration::Function(function) => {
                out.insert(function.name.clone());
            }
            aim::Declaration::Class(class) => {
                out.insert(class.name.clone());
                for member in &class.members {
                    if let aim::ClassElement::Method(method) = member {
                        out.insert(method.key.clone());
                    }
                }
            }
            aim::Declaration::Variable(variable) => {
                for declarator in &variable.declarations {
                    if let aim::BindingPattern::Identifier(name) = &declarator.binding {
                        out.insert(name.clone());
                    }
                }
            }
            aim::Declaration::Namespace(namespace) => {
                out.insert(namespace.name.clone());
            }
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(&file.statements, &mut out);
    for component in &file.components {
        out.insert(component.name.clone());
        for member in &component.methods {
            out.insert(member.key.clone());
        }
    }
    out
}

#[test]
fn fixtures_produce_one_record_class_and_meet_the_reference() {
    use crate::aim::backend::abc::record::lower_record;
    let fixtures = fixtures();
    if fixtures.is_empty() {
        println!("RECORD no fixture has both actual.ts and actual/modules.abc -- skipped");
        return;
    }
    let mut totals = RecordTotals {
        fixtures: fixtures.len(),
        ..RecordTotals::default()
    };
    for fixture in &fixtures {
        let Ok(source) = fs::read_to_string(&fixture.ts) else {
            continue;
        };
        totals.source_read += 1;
        let Some(aim_file) = crate::build::lower::staged_text::lower(&source) else {
            totals.parse_skipped += 1;
            continue;
        };
        let Some(record) = fixture.record.clone() else {
            continue;
        };
        let lowered = match lower_record(&aim_file, &record) {
            Ok(lowered) => lowered,
            Err(error) => {
                totals
                    .write_failures
                    .push(format!("{}: lower: {error}", fixture.name));
                continue;
            }
        };
        totals.lowered += 1;
        totals.flattened_collisions += lowered.report.flattened_collisions;
        totals.methods += lowered.report.methods;
        let bytes = match write_program(&lowered.program) {
            Ok(bytes) => bytes,
            Err(error) => {
                totals
                    .write_failures
                    .push(format!("{}: write: {error}", fixture.name));
                continue;
            }
        };
        let mine = AbcFile::parse(&bytes).expect("the writer's own bytes parse");
        let invariants = mine.verify();
        let name_less = mine.name_strings().unwrap_or_default().is_empty();
        let unexpected: Vec<String> = invariants
            .failures()
            .into_iter()
            .filter(|check| !(name_less && check == "strings_reencode"))
            .collect();
        assert!(
            unexpected.is_empty(),
            "{}: own record output fails {unexpected:?}",
            fixture.name
        );
        totals.self_checks += invariants.pass_count();
        totals.self_checks_total += invariants.total_checks();

        // --- our side ---
        let mine_items = mine.class_items().expect("class items parse");
        if mine_items.len() == 1 {
            totals.one_class += 1;
        }
        let descriptor = record_descriptor(&record);
        if mine_items.first().map(ClassItem::name_str) == Some(descriptor.clone()) {
            totals.record_descriptor += 1;
        }
        let mine_records = mine.records().expect("our records decode");
        totals.literal_checks_total += 2;
        if mine_records.len() == 1
            && mine_records[0].scope_names.is_some()
            && mine_records[0].module_record.is_some()
        {
            totals.literal_checks += 2;
        }
        let Some(mine_record) = mine_records.first() else {
            continue;
        };

        // --- the reference ---
        let real_bytes = fs::read(&fixture.abc).expect("read the reference abc");
        let Ok(real) = AbcFile::parse(&real_bytes) else {
            totals.unreadable_reference += 1;
            continue;
        };
        let real_records = real.records().unwrap_or_default();
        let Some(real_record) = real_records.iter().find(|item| item.name == descriptor) else {
            continue;
        };
        totals.reference_record += 1;

        if mine_record.field_names() == real_record.field_names() {
            totals.six_field_names += 1;
        }
        let our_types: Vec<u16> = mine_record.fields.iter().map(|(_, f)| f.type_idx).collect();
        let real_types: Vec<u16> = real_record.fields.iter().map(|(_, f)| f.type_idx).collect();
        if !our_types.is_empty() && our_types == real_types {
            totals.field_types += 1;
        }
        let flags_match = [
            "pkgName",
            "isCommonjs",
            "hasTopLevelAwait",
            "isSharedModule",
        ]
        .iter()
        .all(|name| {
            let ours = mine_record
                .fields
                .iter()
                .find(|(field, _)| field.starts_with(name))
                .and_then(|(_, item)| item.value());
            let theirs = real_record
                .fields
                .iter()
                .find(|(field, _)| field.starts_with(name))
                .and_then(|(_, item)| item.value());
            ours.is_some() && ours == theirs
        });
        if flags_match {
            totals.flag_values += 1;
        } else if std::env::var("RECORD_DIAG").is_ok() {
            println!(
                "RECORD-DIFF flags {} ours={:?} theirs={:?}",
                fixture.name,
                mine_record
                    .fields
                    .iter()
                    .map(|(n, f)| (n.clone(), f.value()))
                    .collect::<Vec<_>>(),
                real_record
                    .fields
                    .iter()
                    .map(|(n, f)| (n.clone(), f.value()))
                    .collect::<Vec<_>>()
            );
        }

        let ours = mine_record.scope_name_strings();
        let theirs = real_record.scope_name_strings();
        if ours == theirs {
            totals.scope_names += 1;
        } else if std::env::var("RECORD_DIAG").is_ok() {
            let missing: Vec<&String> = theirs.iter().filter(|name| !ours.contains(name)).collect();
            let extra: Vec<&String> = ours.iter().filter(|name| !theirs.contains(name)).collect();
            println!(
                "RECORD-DIFF scope {} ours={:?} theirs={:?} missing={:?} extra={:?}",
                fixture.name, ours, theirs, missing, extra
            );
        }
        let missing: Vec<&String> = theirs.iter().filter(|name| !ours.contains(name)).collect();
        let extra: Vec<&String> = ours.iter().filter(|name| !theirs.contains(name)).collect();
        totals.scope_names_missing += missing.len();
        totals.scope_names_extra += extra.len();
        if !missing.is_empty() || !extra.is_empty() {
            match (missing.is_empty(), extra.is_empty()) {
                (true, false) => totals.scope_extras_only += 1,
                (false, true) => totals.scope_missing_only += 1,
                _ => totals.scope_mismatch_both += 1,
            }
        }
        let declared = declared_names(&aim_file);
        totals.scope_extra_declared += extra
            .iter()
            .filter(|name| declared.contains(**name))
            .count();
        totals.scope_missing_synthesised += missing
            .iter()
            .filter(|name| !declared.contains(**name))
            .count();

        // --- the main criterion: method names in their mangled form ---
        totals.mangled_collisions += lowered.report.mangled_collisions;
        totals.mangle_mismatch += lowered.report.mangle_mismatch;
        if let (Ok(mine_items), Ok(real_items)) = (mine.class_items(), real.class_items()) {
            if let (Some(mine_item), Some(real_item)) = (
                class_of(&mine_items, &descriptor),
                class_of(&real_items, &descriptor),
            ) {
                let our_names: BTreeSet<String> =
                    method_names_of(mine.buf, mine_item).into_iter().collect();
                let their_names = method_names_of(real.buf, real_item);
                totals.method_names_mine += our_names.len();
                totals.method_names_reference += their_names.len();
                let exact = their_names
                    .iter()
                    .filter(|name| our_names.contains(name.as_str()))
                    .count();
                totals.method_names_exact += exact;
                if std::env::var("MANGLE_ROWS").is_ok() {
                    println!(
                        "MANGLE-ROW {} {} {}",
                        fixture.name,
                        exact,
                        their_names.len()
                    );
                }
                if std::env::var("MANGLE_DIAG").is_ok() && exact != their_names.len() {
                    let missing: Vec<&String> = their_names
                        .iter()
                        .filter(|name| !our_names.contains(name.as_str()))
                        .collect();
                    let extra: Vec<&String> = our_names
                        .iter()
                        .filter(|name| !their_names.contains(name))
                        .collect();
                    println!(
                        "MANGLE-DIFF {} exact={}/{} missing={:?} extra={:?}",
                        fixture.name,
                        exact,
                        their_names.len(),
                        &missing[..],
                        &extra[..extra.len().min(8)]
                    );
                }
            }
        }

        // --- class buffers, value for value ---
        //
        // The payloads of `METHOD` and `STRING` literals are absolute offsets into the file
        // that holds them, so two programs can never agree byte for byte here; what can
        // agree is the value sequence once the offsets are resolved, which is what
        // `ark_disasm` prints and what this comparison uses.
        let ours = our_class_buffers(&lowered);
        totals.class_buffers += ours.len();
        // Only a fixture whose `ark_disasm` dump is in the repo can be compared at all.
        if fixture.disasm.is_file() {
            let reference_buffers = reference_class_buffers(&fixture.disasm);
            totals.class_buffers_reference += reference_buffers.len();
            for (name, values) in &ours {
                totals.class_buffers_compared += 1;
                match reference_buffers.get(name) {
                    Some(theirs) if theirs == values => totals.class_buffers_matched += 1,
                    Some(theirs) => {
                        totals.class_buffers_differ += 1;
                        if std::env::var("BUFFER_DIAG").is_ok() {
                            println!(
                                "BUFFER-DIFF {} class={} ours={:?} theirs={:?}",
                                fixture.name, name, values, theirs
                            );
                        }
                    }
                    None => {
                        totals.class_buffers_missing += 1;
                        if std::env::var("BUFFER_DIAG").is_ok() {
                            println!(
                                "BUFFER-NOREF {} class={} ours={:?}",
                                fixture.name, name, values
                            );
                        }
                    }
                }
            }
        }

        if mine_record.module_record == real_record.module_record {
            totals.module_record += 1;
        } else if std::env::var("RECORD_DIAG").is_ok() {
            println!(
                "RECORD-DIFF module {} ours={:?} theirs={:?}",
                fixture.name, mine_record.module_record, real_record.module_record
            );
        }
        if let (Some(ours), Some(theirs)) = (&mine_record.module_record, &real_record.module_record)
        {
            let sections: [(usize, &Vec<String>, &Vec<String>); 1] =
                [(0, &ours.requests, &theirs.requests)];
            if sections[0].1 == sections[0].2 {
                totals.module_requests += 1;
            }
            if ours.regular == theirs.regular {
                totals.module_regular += 1;
            }
            if ours.namespace == theirs.namespace {
                totals.module_namespace += 1;
            }
            if ours.local_exports == theirs.local_exports {
                totals.module_local_exports += 1;
            }
            if ours.indirect_exports == theirs.indirect_exports {
                totals.module_indirect += 1;
            }
            if ours.star_exports == theirs.star_exports {
                totals.module_star += 1;
            }
        }
    }

    assert!(
        totals.write_failures.is_empty(),
        "record lowering/writing failed: {:?}",
        totals.write_failures
    );
    println!(
        "RECORD TOTAL fixtures={} source_read={} parse_skipped={} lowered={} \
             unreadable_reference={}",
        totals.fixtures,
        totals.source_read,
        totals.parse_skipped,
        totals.lowered,
        totals.unreadable_reference
    );
    println!(
        "RECORD SHAPE one_class={}/{} record_descriptor={} reference_record={} \
             six_field_names={} field_types={} flag_values={}",
        totals.one_class,
        totals.lowered,
        totals.record_descriptor,
        totals.reference_record,
        totals.six_field_names,
        totals.field_types,
        totals.flag_values
    );
    println!(
        "RECORD LITERAL scope_names={}/{} module_record={}/{} \
             self_checks={}/{} literal_arrays={}/{}",
        totals.scope_names,
        totals.reference_record,
        totals.module_record,
        totals.reference_record,
        totals.self_checks,
        totals.self_checks_total,
        totals.literal_checks,
        totals.literal_checks_total
    );
    println!(
        "RECORD MODULE sections requests={} regular={} namespace={} local_exports={} \
             indirect={} star={} (of {})",
        totals.module_requests,
        totals.module_regular,
        totals.module_namespace,
        totals.module_local_exports,
        totals.module_indirect,
        totals.module_star,
        totals.reference_record
    );
    println!(
        "RECORD GAP scope_names missing_entries={} extra_entries={} \
             extras_only_fixtures={} missing_only_fixtures={} both_fixtures={} \
             extra_declared_in_source={} missing_synthesised={}",
        totals.scope_names_missing,
        totals.scope_names_extra,
        totals.scope_extras_only,
        totals.scope_missing_only,
        totals.scope_mismatch_both,
        totals.scope_extra_declared,
        totals.scope_missing_synthesised
    );
    println!(
        "RECORD FLATTEN flattened_methods={} collisions={} mangled_collisions={} \
             mangle_mismatch={}",
        totals.methods,
        totals.flattened_collisions,
        totals.mangled_collisions,
        totals.mangle_mismatch
    );
    println!(
        "RECORD BUFFER emitted={} compared={} matched={} differ={} no_reference={} \
             reference={}",
        totals.class_buffers,
        totals.class_buffers_compared,
        totals.class_buffers_matched,
        totals.class_buffers_differ,
        totals.class_buffers_missing,
        totals.class_buffers_reference
    );
    println!(
        "RECORD MANGLE reference_methods={} exact={} mine={}",
        totals.method_names_reference, totals.method_names_exact, totals.method_names_mine
    );
}

/// The first batch's readings: what the generator produced, whether every byte it wrote
/// decodes back to itself, and whether the bytes equal the reference method's body.
///
/// The reference is the same `fixtures/*/actual/modules.abc` the other drivers use. A
/// method is paired with the reference's method of the same source name: the product mangles
/// method names (`#~@0>#initialRender`), but the part after the last `#` is the source name,
/// and the reference record carries exactly the methods this lowering flattens.
#[test]
fn a_module_lowers_every_record_into_one_program() {
    // `AsmEmitter::EmitPrograms` (`assembler/assembly-emitter.cpp:1371-1397`) emits one
    // `pandasm::Program` per module, so two source files are two records in one program --
    // not two programs. The literal-array indexes have to stay distinct across files
    // because `FieldValue::LiteralArray` refers to `SkeletonProgram::literals` by index.
    let index = aim_file("function page(): void {} class Page { render(): void {} }");
    let ability = aim_file("function boot(): void {} class Boot { onCreate(): void {} }");
    let lowered = lower_program_files([
        (&index, "entry/src/main/ets/pages/Index"),
        (&ability, "entry/src/main/ets/entryability/EntryAbility"),
    ])
    .expect("both files lower");
    assert_eq!(
        lowered.program.classes.len(),
        2,
        "one record per source file"
    );
    let names: Vec<&str> = lowered
        .program
        .classes
        .iter()
        .map(|class| class.name.as_str())
        .collect();
    assert!(names.contains(&"L&entry/src/main/ets/pages/Index&;"));
    assert!(names.contains(&"L&entry/src/main/ets/entryability/EntryAbility&;"));
    // The literal arrays are additive across files, so no index collides: the module's
    // count is exactly the two files' counts added.
    let alone =
        crate::aim::backend::abc::record::lower_record(&index, "entry/src/main/ets/pages/Index")
            .expect("index alone")
            .program
            .literals
            .len()
            + crate::aim::backend::abc::record::lower_record(
                &ability,
                "entry/src/main/ets/entryability/EntryAbility",
            )
            .expect("ability alone")
            .program
            .literals
            .len();
    assert!(
        alone > 2,
        "each record carries scopeNames + moduleRecordIdx + class buffers"
    );
    assert_eq!(lowered.program.literals.len(), alone);
    // The module report is the sum of the two files' reports.
    assert_eq!(lowered.report.classes, 2);
    assert_eq!(lowered.report.literal_arrays, alone);
    // The first file's methods only land on the first file's record.
    let index_class = lowered
        .program
        .classes
        .iter()
        .find(|class| class.name == "L&entry/src/main/ets/pages/Index&;")
        .expect("the page record");
    assert!(index_class
        .methods
        .iter()
        .any(|m| m.name.contains("render")));
    assert!(!index_class
        .methods
        .iter()
        .any(|m| m.name.contains("onCreate")));
}

mod codegen {
    use super::*;
    use crate::aim::backend::abc::body;
    use crate::aim::backend::abc::code::CodeItem;
    use crate::aim::backend::abc::record::flattened_sources;
    use crate::aim::backend::abc::writer::write_program;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Totals {
        fixtures: usize,
        lowered: usize,
        /// Records emitted across every fixture's whole-module program.
        records: usize,
        /// Fixtures whose program carries more than the page's own record.
        multi_record: usize,
        methods: usize,
        bodies: usize,
        generated: usize,
        degraded: usize,
        shapes: BTreeMap<&'static str, usize>,
        reasons: BTreeMap<&'static str, usize>,
        string_gap_bodies: usize,
        string_gap_names: usize,
        written: usize,
        in_program: usize,
        decodes: usize,
        reencodes: usize,
        sizes: usize,
        paired: usize,
        exact: usize,
        mismatch: usize,
        no_reference: usize,
        args_checked: usize,
        args_agree: usize,
        by_shape: BTreeMap<String, (usize, usize)>,
        generated_exact: usize,
        generated_mismatch: usize,
        generated_no_reference: usize,
        /// Bodies whose *written* bytes -- with every `u16` id operand resolved by the
        /// entity-id table -- equal the reference body.
        ///
        /// `exact` above compares the *planned* body, whose id operands are still the
        /// zero placeholders [`super::id_table::IdPatch`] fills in later, so it can only
        /// agree with a reference body that names no item at all. This counter is the
        /// byte-level reading a body that uses `lda.str`/`ldobjbyname`/`call*withname`
        /// needs, and it is strictly stronger: it also fails when the id resolves to a
        /// different item than the producer's.
        written_exact: usize,
        written_mismatch: usize,
        generated_written_exact: usize,
        generated_written_mismatch: usize,
        /// Bodies whose instruction stream equals the reference's once **both** sides'
        /// `u16` id operands are masked at our own patch sites.
        ///
        /// This is the reading an id-carrying body can be held to before the whole
        /// module's referenced-item set exists: a string id is a rank over every method,
        /// literal array and string the module's bodies reference
        /// (`AsmEmitter::AddBytecodeIndexDependencies`, `assembler/assembly-emitter.cpp:540-591`),
        /// so until `func_main_0` and the class bodies emit their `definefunc` /
        /// `defineclasswithbuffer` operands the ranks are shorter than the producer's and
        /// no id can be byte-equal. Everything else -- opcode, operand layout, register
        /// numbers, inline-cache slots, jump encodings -- is compared verbatim, so this
        /// counter does check that the walker selected the producer's *instructions*.
        /// The shared `METHOD_STRING_LITERAL` region sizes: ours as written, the
        /// reference's as read. The id of an operand is its rank in that region, so this
        /// pair says how far our referenced-item set still is from the producer's.
        our_index: usize,
        reference_index: usize,
        structure_exact: usize,
        structure_mismatch: usize,
        generated_structure_exact: usize,
        generated_structure_mismatch: usize,
        degraded_exact: Vec<String>,
        generated_samples: Vec<String>,
        examples: Vec<String>,
        structure_examples: Vec<String>,
        arg_diffs: Vec<String>,
    }

    /// The reference's method bodies for one class, keyed by the source name the product
    /// keeps as the last `#`-separated segment of the mangled name.
    ///
    /// `lower.rs` has a `source_method_name` for the same rule, but it drops the `#*#` /
    /// `#&@…*#` spellings, which stand for module-scope functions and closures -- exactly
    /// the methods this reading has to pair -- so the suffix is computed here.
    fn reference_bodies(file: &AbcFile<'_>, class_name: &str) -> BTreeMap<String, Vec<CodeItem>> {
        let mut out: BTreeMap<String, Vec<CodeItem>> = BTreeMap::new();
        let Ok(classes) = file.class_items() else {
            return out;
        };
        for class in classes {
            if class.name_str() != class_name {
                continue;
            }
            for method in &class.methods {
                let Some(offset) = method.code_off else {
                    continue;
                };
                let Ok(parsed) = CodeItem::parse(file.buf, offset as usize) else {
                    continue;
                };
                let Some(name) = file.name_at(method.name_off) else {
                    continue;
                };
                // The producer mangles a method name as `#~@0>#<source name>`; an
                // accessor pair keeps one name for the getter and `<name>^1` for the
                // setter, so the suffix loses its `^n` here to pair both halves with the
                // two AIM accessors that share the name.
                let suffix = name.rsplit('#').next().unwrap_or(&name);
                let source_name = match suffix.split_once('^') {
                    Some((base, index)) if index.chars().all(|c| c.is_ascii_digit()) => {
                        base.to_string()
                    }
                    _ => suffix.to_string(),
                };
                // A constructor is filed under `#<chain>=#<class>`, so the source name
                // (`<ctor>` in AIM) is not enough to pair it: the full mangled name is
                // filed as a second key, which is what the pairing below reads for a
                // constructor body.
                out.entry(source_name)
                    .or_default()
                    .push(parsed.item.clone());
                out.entry(name.to_string()).or_default().push(parsed.item);
            }
        }
        out
    }

    /// The shape label a body got, taken from the call that produced its bytes.
    ///
    /// `SkeletonMethod::outcome` is set by the same function that generated or degraded the
    /// body, so the reading cannot report a shape the file does not have. The source-side
    /// facts are only a fallback for a body no such call produced.
    fn label(
        source: &crate::aim::backend::abc::record::FlatMethod<'_>,
        method: &crate::aim::backend::abc::writer::SkeletonMethod,
    ) -> String {
        if let Some(outcome) = method.outcome {
            return String::from(outcome);
        }
        if let Some(reason) = source.degraded {
            return String::from(reason);
        }
        if source.synthesised {
            return String::from("component-build");
        }
        match (&source.header.refusal(), source.body) {
            (Some(reason), _) => String::from(*reason),
            (None, None) => String::from("no-body"),
            (None, Some(_)) => String::from("unlabelled"),
        }
    }

    #[test]
    fn fixtures_generate_method_bodies_and_match_the_reference() {
        let fixtures = fixtures();
        if fixtures.is_empty() {
            println!("CODEGEN no fixture has both actual.ts and actual/modules.abc -- skipped");
            return;
        }
        let mut totals = Totals {
            fixtures: fixtures.len(),
            ..Totals::default()
        };
        for fixture in &fixtures {
            let Ok(source) = fs::read_to_string(&fixture.ts) else {
                continue;
            };
            let Some(aim_file) = crate::build::lower::staged_text::lower(&source) else {
                continue;
            };
            let Some(record) = fixture.record.clone() else {
                continue;
            };
            let mut scratch = LowerReport::default();
            let sources = flattened_sources(&aim_file, &record, &mut scratch, false);
            // --- whole-program emission ------------------------------------------
            //
            // One `Program` per **staged source file**, and `progsInfo_` is a
            // `std::map` keyed by the filesInfo `cache_file_path` column
            // (`aot/options.cpp:105-127`, `compiler/core/compileQueue.cpp:97`), so
            // `AsmEmitter::EmitPrograms` walks the programs in staged-path order
            // (`aot/emitFiles.cpp:96-100`) and every record's items are created in that
            // order. The staged set is the one `build::ets_assemble` writes for a package:
            // the module's sources at `<module>/<rel>.ts` plus the generated resource-table
            // module at `<module>/build/default/generated/r/default/ResourceTable.ts` whose
            // body is `export {};` (`ets_assemble.rs:2331-2336`). The page owns an ordinary
            // staged path, so it is not pushed first.
            //
            // Why the order is the record order: `HandleRecord` creates each record's
            // class item while `MakeRecordItems` walks `program.record_table`, and the
            // outer loop is the program list, so the class items of the whole file are
            // created program by program (`assembler-emitter.cpp:886-905`, `:1405-1420`).
            let module = record.split('/').next().unwrap_or("entry").to_string();
            // (staged path, the page's already-lowered file, its text, its record)
            let mut staged: Vec<(String, Option<&aim::AimFile>, String, String)> = Vec::new();
            staged.push((
                format!("{module}/build/default/generated/r/default/ResourceTable.ts"),
                None,
                String::from("export {};\n"),
                format!("{module}/build/generated/r/ResourceTable"),
            ));
            for (staged_path, text, other_record) in
                project_sources(&fixture.case, &record, &source)
            {
                staged.push((staged_path, None, text, other_record));
            }
            let page_rel = record
                .strip_prefix(&format!("{module}/src/main/ets/"))
                .unwrap_or(&record);
            staged.push((
                format!("{module}/{page_rel}.ts"),
                Some(&aim_file),
                String::new(),
                record.clone(),
            ));
            staged.sort_by(|left, right| left.0.cmp(&right.0));
            let mut lowering = ProgramLowering::new(false);
            let mut page_report: Option<LowerReport> = None;
            for (_, lowered_page, text, staged_record) in &staged {
                let owned;
                let aimed: &aim::AimFile = match lowered_page {
                    Some(file) => file,
                    None => {
                        let Some(file) = crate::build::lower::staged_text::lower(text) else {
                            continue;
                        };
                        owned = file;
                        &owned
                    }
                };
                let Ok(report) = lowering.push(aimed, staged_record) else {
                    continue;
                };
                if staged_record == &record {
                    page_report = Some(report);
                }
            }
            let Some(page_report) = page_report else {
                continue;
            };
            totals.records += lowering.records();
            if lowering.records() > 1 {
                totals.multi_record += 1;
            }
            let lowered = lowering.finish();
            let Some(page_class) = lowered
                .program
                .classes
                .iter()
                .position(|class| class.name == record_descriptor(&record))
            else {
                continue;
            };
            totals.lowered += 1;
            // The stage counts are the **page's**, not the module's: the program carries
            // every record now, but the reference pairing is the page record's.
            totals.methods += page_report.methods;
            totals.bodies += page_report.bodies;
            for (shape, count) in &page_report.body_shapes {
                *totals.shapes.entry(shape).or_default() += count;
                totals.generated += count;
            }
            for (reason, count) in &page_report.body_degraded {
                *totals.reasons.entry(reason).or_default() += count;
                totals.degraded += count;
            }
            totals.string_gap_bodies += page_report.string_gap_bodies;
            totals.string_gap_names += page_report.string_gap_names;
            let Ok(bytes) = write_program(&lowered.program) else {
                continue;
            };
            let mine = AbcFile::parse(&bytes).expect("the writer's own bytes parse");
            let descriptor = record_descriptor(&record);
            let class = mine
                .class_items()
                .expect("class items parse")
                .into_iter()
                .find(|class| class.name_str() == descriptor)
                .expect("the page's record is in the written program");
            let program_items: Vec<CodeItem> = lowered.program.classes[page_class]
                .methods
                .iter()
                .filter_map(|method| method.code.as_ref().map(|code| code.item()))
                .collect();
            // The written class lists its methods in layout (mangled-name) order, not in
            // the plan's declaration order, so a written body is found by the name it is
            // filed under -- the same key the pairing below already asserts.
            let written_bodies: BTreeMap<String, CodeItem> = class
                .methods
                .iter()
                .filter_map(|method| {
                    let offset = method.code_off?;
                    let name = mine.name_at(method.name_off)?.to_string();
                    let parsed = CodeItem::parse(mine.buf, offset as usize).ok()?;
                    Some((name, parsed.item))
                })
                .collect();
            // An id operand is a placeholder in the planned body and a resolved table id in
            // the written one (`SkeletonCode::id_patches` are filled only once the entity-id
            // table exists), so the two sides are compared with exactly those operand bytes
            // masked. Every other byte of every body is still compared verbatim.
            let masked_items: BTreeMap<String, (CodeItem, Vec<usize>)> = lowered.program.classes
                [page_class]
                .methods
                .iter()
                .filter_map(|method| {
                    let code = method.code.as_ref()?;
                    let sites: Vec<usize> = code.id_patches.iter().map(|patch| patch.at).collect();
                    let mut item = code.item();
                    for at in &sites {
                        if at + 2 <= item.instructions.len() {
                            item.instructions[*at..*at + 2].fill(0);
                        }
                    }
                    Some((method.name.clone(), (item, sites)))
                })
                .collect();

            // --- self-consistency: every written body decodes back to its own bytes ------
            for item in &program_items {
                let Ok(stream) = item.decode() else {
                    continue;
                };
                let ends = stream.last().map(|last| last.next_pc());
                if ends == Some(item.instructions.len())
                    && item.code_size() as usize == item.instructions.len()
                {
                    totals.decodes += 1;
                }
                let mut reencodes = true;
                for instruction in &stream {
                    let start = instruction.pc;
                    let end = instruction.next_pc();
                    match instruction.encode() {
                        Ok(again) if again == item.instructions[start..end] => {}
                        _ => {
                            reencodes = false;
                            break;
                        }
                    }
                }
                if reencodes {
                    totals.reencodes += 1;
                }
                if item.code_size() as usize == item.instructions.len() {
                    totals.sizes += 1;
                }
            }
            for method in &class.methods {
                let Some(offset) = method.code_off else {
                    continue;
                };
                let Ok(parsed) = CodeItem::parse(mine.buf, offset as usize) else {
                    continue;
                };
                totals.written += 1;
                let masked_match = mine
                    .name_at(method.name_off)
                    .and_then(|name| masked_items.get(&name))
                    .is_some_and(|(expected, sites)| {
                        let mut actual = parsed.item.clone();
                        for at in sites {
                            if at + 2 <= actual.instructions.len() {
                                actual.instructions[*at..*at + 2].fill(0);
                            }
                        }
                        actual == *expected
                    });
                if program_items.contains(&parsed.item) || masked_match {
                    totals.in_program += 1;
                }
            }

            // --- the reference --------------------------------------------------------
            let real_bytes = fs::read(&fixture.abc).expect("read the reference abc");
            let Ok(real) = AbcFile::parse(&real_bytes) else {
                continue;
            };
            let reference = reference_bodies(&real, &descriptor);
            totals.our_index += mine.method_region_index.len();
            totals.reference_index += real.method_region_index.len();
            // `flattened_sources` and the program's method list are built in the same order.
            assert_eq!(
                sources.len(),
                lowered.program.classes[page_class].methods.len()
            );
            for (source_method, method) in sources
                .iter()
                .zip(lowered.program.classes[page_class].methods.iter())
            {
                // The written name is the mangled one; `name` keeps the source spelling.
                let filed = if source_method.mangled.is_empty() {
                    &source_method.name
                } else {
                    &source_method.mangled
                };
                assert_eq!(filed, &method.name, "same order");
                let Some(code) = method.code.as_ref() else {
                    continue;
                };
                let label = label(source_method, method);
                let generated = body::generated_label(&label);
                let slots = totals.by_shape.entry(label.clone()).or_default();
                slots.1 += 1;
                totals.paired += 1;
                let ours = code.item();
                // Two source shapes have no name the reference keeps: a constructor's AIM
                // name is the `<ctor>` placeholder (`#<chain>=#<class>` is what the class
                // buffer files it as) and a hoisted closure's is empty, because the producer
                // files it under a mangled name (`#*#^1`, `#~@0>@1*#double`,
                // `mangle.rs`). Both pair by the name they are **filed** under, which is
                // also how the reference indexes a method item.
                let reference_key =
                    if source_method.name == "<ctor>" || source_method.closure.is_some() {
                        filed.as_str()
                    } else {
                        source_method.name.as_str()
                    };
                match reference.get(reference_key) {
                    None => {
                        totals.no_reference += 1;
                        if generated {
                            totals.generated_no_reference += 1;
                            totals.examples.push(format!(
                                "no-reference {} name={} label={} params={} bytes={:02x?}",
                                fixture.name,
                                source_method.name,
                                label,
                                source_method.header.params,
                                ours.instructions
                            ));
                        }
                    }
                    Some(candidates) => {
                        totals.args_checked += 1;
                        if candidates
                            .iter()
                            .any(|other| other.num_args == ours.num_args)
                        {
                            totals.args_agree += 1;
                        } else if totals.arg_diffs.len() < 40 {
                            let theirs = candidates.iter().next().expect("one candidate");
                            totals.arg_diffs.push(format!(
                                "{} label={} name={} params={} ours={} theirs={}",
                                fixture.name,
                                label,
                                source_method.name,
                                source_method.header.params,
                                ours.num_args,
                                theirs.num_args
                            ));
                        }
                        let structure_matches =
                            masked_items
                                .get(&method.name)
                                .is_some_and(|(expected, sites)| {
                                    candidates.iter().any(|other| {
                                        if other.num_args != expected.num_args
                                            || other.instructions.len()
                                                != expected.instructions.len()
                                        {
                                            return false;
                                        }
                                        let mut theirs = other.clone();
                                        for at in sites {
                                            if at + 2 <= theirs.instructions.len() {
                                                theirs.instructions[*at..*at + 2].fill(0);
                                            }
                                        }
                                        theirs == *expected
                                    })
                                });
                        if structure_matches {
                            totals.structure_exact += 1;
                            if generated {
                                totals.generated_structure_exact += 1;
                            }
                        } else {
                            totals.structure_mismatch += 1;
                            if generated {
                                totals.generated_structure_mismatch += 1;
                                if std::env::var("CODEGEN_DIAG").is_ok()
                                    && totals.structure_examples.len() < 30
                                {
                                    let theirs = candidates.iter().next().expect("one");
                                    totals.structure_examples.push(format!(
                                            "{} label={} name={} params={} ours(vregs={} args={} {:02x?}) \
                                             theirs(vregs={} args={} {:02x?})",
                                            fixture.name,
                                            label,
                                            source_method.name,
                                            source_method.header.params,
                                            ours.num_vregs,
                                            ours.num_args,
                                            ours.instructions,
                                            theirs.num_vregs,
                                            theirs.num_args,
                                            theirs.instructions
                                        ));
                                }
                            }
                        }
                        let written = written_bodies.get(&method.name);
                        let written_matches = written
                            .is_some_and(|body| candidates.iter().any(|other| other == body));
                        if written_matches {
                            totals.written_exact += 1;
                            if generated {
                                totals.generated_written_exact += 1;
                            }
                        } else {
                            totals.written_mismatch += 1;
                            if generated {
                                totals.generated_written_mismatch += 1;
                            }
                        }
                        if candidates.contains(&ours) {
                            totals.exact += 1;
                            slots.0 += 1;
                            if generated {
                                totals.generated_exact += 1;
                                if std::env::var("CODEGEN_DIAG").is_ok()
                                    && totals.generated_samples.len() < 700
                                {
                                    totals.generated_samples.push(format!(
                                        "{} label={} name={} params={} bytes={:02x?}",
                                        fixture.name,
                                        label,
                                        source_method.name,
                                        source_method.header.params,
                                        ours.instructions
                                    ));
                                }
                            } else if std::env::var("CODEGEN_DIAG").is_ok()
                                && totals.degraded_exact.len() < 20
                            {
                                totals.degraded_exact.push(format!(
                                    "{} label={} name={} bytes={:02x?}",
                                    fixture.name, label, source_method.name, ours.instructions
                                ));
                            }
                        } else {
                            totals.mismatch += 1;
                            if generated {
                                totals.generated_mismatch += 1;
                            }
                            if generated {
                                let theirs = candidates.iter().next().expect("one candidate");
                                totals.examples.push(format!(
                                    "{} {} ours(vregs={} args={} {:02x?}) written({:02x?}) \
                                         theirs(vregs={} args={} {:02x?})",
                                    fixture.name,
                                    source_method.name,
                                    ours.num_vregs,
                                    ours.num_args,
                                    ours.instructions,
                                    written.map(|body| body.instructions.clone()),
                                    theirs.num_vregs,
                                    theirs.num_args,
                                    theirs.instructions
                                ));
                            }
                        }
                    }
                }
            }
        }
        println!(
            "CODEGEN PROGRAM records={} fixtures_with_more_than_one={}",
            totals.records, totals.multi_record
        );
        println!(
            "CODEGEN TOTAL fixtures={} lowered={} methods={} bodies={}",
            totals.fixtures, totals.lowered, totals.methods, totals.bodies
        );
        println!(
            "CODEGEN SHAPE generated={} empty={} return_void={} return_immediate={} \
                 return_local={}",
            totals.generated,
            totals.shapes.get("empty").copied().unwrap_or(0),
            totals.shapes.get("return-void").copied().unwrap_or(0),
            totals.shapes.get("return-immediate").copied().unwrap_or(0),
            totals.shapes.get("return-local").copied().unwrap_or(0)
        );
        println!(
            "CODEGEN DEGRADED degraded={} reasons={:?}",
            totals.degraded, totals.reasons
        );
        println!(
            "CODEGEN STRING-GAP bodies={} names={} (a STRING_ID the generated stream lacks)",
            totals.string_gap_bodies, totals.string_gap_names
        );
        println!(
            "CODEGEN SELF bodies={} decode={} reencode={} code_size={}",
            totals.paired, totals.decodes, totals.reencodes, totals.sizes
        );
        println!(
            "CODEGEN WRITTEN items={} in_program={}",
            totals.written, totals.in_program
        );
        println!(
            "CODEGEN INDEX ours={} reference={} ratio={:.3}",
            totals.our_index,
            totals.reference_index,
            totals.our_index as f64 / totals.reference_index.max(1) as f64
        );
        println!(
            "CODEGEN REFERENCE paired={} exact={} mismatch={} no_reference={} \
                 num_args_agree={}/{paired}",
            totals.paired,
            totals.exact,
            totals.mismatch,
            totals.no_reference,
            totals.args_agree,
            paired = totals.args_checked
        );
        println!(
            "CODEGEN STRUCTURE paired exact={} mismatch={} generated exact={} mismatch={}",
            totals.structure_exact,
            totals.structure_mismatch,
            totals.generated_structure_exact,
            totals.generated_structure_mismatch
        );
        println!(
            "CODEGEN WRITTEN-EXACT paired exact={} mismatch={} generated exact={} mismatch={}",
            totals.written_exact,
            totals.written_mismatch,
            totals.generated_written_exact,
            totals.generated_written_mismatch
        );
        println!(
            "CODEGEN REFERENCE generated exact={} mismatch={} no_reference={} of {}",
            totals.generated_exact,
            totals.generated_mismatch,
            totals.generated_no_reference,
            totals.generated_exact + totals.generated_mismatch + totals.generated_no_reference
        );
        for line in &totals.generated_samples {
            println!("CODEGEN GENERATED-EXACT {line}");
        }
        for line in &totals.degraded_exact {
            println!("CODEGEN DEGRADED-EXACT {line}");
        }
        let mut shapes: Vec<(&String, &(usize, usize))> = totals.by_shape.iter().collect();
        shapes.sort_by_key(|a| std::cmp::Reverse(a.1 .1));
        for (label, (exact, bodies)) in shapes {
            println!("CODEGEN REFERENCE shape {label} = {exact}/{bodies} exact");
        }
        for example in &totals.structure_examples {
            println!("CODEGEN STRUCTURE-DIFF {example}");
        }
        for example in &totals.examples {
            println!("CODEGEN REFERENCE-DIFF {example}");
        }
        if std::env::var("CODEGEN_DIAG").is_ok() {
            for line in &totals.arg_diffs {
                println!("CODEGEN ARG-DIFF {line}");
            }
        }
        assert_eq!(
            totals.decodes, totals.paired,
            "every generated body must decode back to itself"
        );
        assert_eq!(
            totals.reencodes, totals.paired,
            "every generated instruction must re-encode to its own bytes"
        );
        assert_eq!(
            totals.sizes, totals.paired,
            "code_size must be the instruction bytes"
        );
        assert_eq!(
            totals.in_program, totals.written,
            "the written bodies are the program's bodies"
        );
    }
}

/// A sendable class with no written constructor still files its field-type buffer: the
/// implicit constructor's source carries the class declaration, so the record's field-type
/// lookup finds it and the public buffer takes the `LiteralArrayRef` tail (`classDefinition.cpp`
/// `CreateClassPublicBuffer` sendable tail). `fixtures/sendable`'s `Point` pins this.
#[test]
fn an_implicit_constructor_sendable_class_carries_its_field_type_buffer() {
    let src = "@Sendable\nclass Point {\n  x: number = 0\n  y: number = 0\n}\n@Entry\n@Component\nstruct Index {\n  build() {\n    Column() {\n      Text('x')\n    }\n  }\n}\n";
    let opts = crate::build::lower::ets_transpile::TranspileOptions {
        kit_config_dirs: &[],
        project_builders: &[],
        route: None,
    };
    let file = match crate::build::lower::ets_transpile::transpile(src, &opts).expect("transpile") {
        crate::build::lower::ets_transpile::Transpiled::Aim { nodes, .. } => nodes,
        other => panic!("expected aim: {}", other.text()),
    };
    let mut found = false;
    for stmt in &file.statements {
        if let aim::Statement::Declaration(aim::Declaration::Class(c)) = stmt {
            if c.name == "Point" {
                found = true;
                assert!(c.directives.sendable, "Point is sendable");
                let props: Vec<_> = c
                    .members
                    .iter()
                    .filter_map(|m| match m {
                        aim::ClassElement::Property(p) => Some(p),
                        _ => None,
                    })
                    .collect();
                assert_eq!(props.len(), 2, "Point has x/y");
                for p in props {
                    assert!(
                        matches!(
                            p.field_type_members.as_slice(),
                            [aim::FieldTypeMember::Keyword(aim::FieldKeyword::Number)]
                        ),
                        "field {} members: {:?}",
                        p.key,
                        p.field_type_members
                    );
                }
            }
        }
    }
    assert!(found, "Point class present");
    let mut program = SkeletonProgram::new();
    let report = crate::aim::backend::abc::record::lower_record_into(
        &mut program,
        &file,
        "entry/src/main/ets/pages/Index",
        false,
    )
    .expect("lower");
    let names = report.class_buffer_names.clone();
    let idx = names.iter().position(|n| n == "Point");
    assert!(idx.is_some(), "Point buffer present, names: {names:?}");
    let lit = program.class_buffers[idx.unwrap()];
    let SkeletonLiteral::Tagged(array) = &program.literals[lit] else {
        panic!("Point buffer is tagged");
    };
    let has_ref = array
        .values
        .iter()
        .any(|v| matches!(v, LiteralValue::LiteralArrayRef(_)));
    assert!(
        has_ref,
        "Point buffer carries field-type ref: {:?}",
        array.values
    );
}
