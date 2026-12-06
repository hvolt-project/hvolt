//! C9 dual-arm gate: the tables the syntax arm reads are field-for-field the tables the
//! default arm reads, and the heritage rules answer the same diagnostics from both bases.
//!
//! One pass over the fixture corpus (`fixtures/**/*.ets` and `**/*.ts`, symlinks skipped) per
//! file:
//!
//! 1. parse the same masked view the production entry parses (`parser_view` + `oxc`);
//! 2. parse the typed tree; count a tree that is unavailable (parse failure / recovery
//!    regions) explicitly — it is never "no difference";
//! 3. compare the **typed** tables (`DerivedTables::from_tree`) with the `oxc` tables on the
//!    26 migrated fields, field by field;
//! 4. count the interface-`extends` half on its own (`members` / `member_types`, the two
//!    tables whose inheritance closure the typed base now runs — see `typed.rs`'s module note),
//!    so the reading states that half is difference-free on its own as well;
//! 5. compare the tables the **syntax arm actually reads** (`from_tree_with_oxc_shapes`) with
//!    the `oxc` tables on all 29 fields — that is the production swap's own equality;
//! 6. run the ten `rules/heritage.rs` rules against a `CheckCtx` holding each arm's tables and
//!    compare `(offset, severity, code, message)` in order.
//!
//! Reading shape: one `C9-*` line per group, printed with `--nocapture`.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;

use super::super::inference::TypeShape;
use super::DerivedTables;
use crate::build::compile::ets_source_map::LineIndex;
use crate::build::stage::ets_checker::checker::diagnostics::CheckCtx;
use crate::build::stage::ets_checker::{parser_view, ArktsRule, ETS_RULES, RULES};

/// The fields the typed base answers. `members` / `member_types` are here because their
/// interface-`extends` inheritance closure now runs on the typed base
/// (`Item::extends_type_clause`); `shapes.*` (`DeclaredShapes`, the type-reading table) is
/// here since C10 answered it from the typed tree too (`typed.rs::shapes_from_tree`), and the
/// syntax arm reads it: `from_tree_with_oxc_shapes` no longer overrides it with the `oxc` base.
const MIGRATED: [&str; 29] = [
    "unannotated_fns",
    "instances",
    "extended_classes",
    "fn_returns",
    "generic_arity",
    "class_member_types",
    "class_names",
    "arity",
    "optional_members",
    "argument_types",
    "parameter_types",
    "array_elements",
    "enums",
    "any_locals",
    "merged_types",
    "method_parameter_types",
    "members",
    "member_types",
    "statics",
    "entries",
    "structs",
    "v2_classes",
    "observed_v2_classes",
    "module_functions",
    "private_members",
    "protected_members",
    "shapes.types",
    "shapes.values",
    "shapes.fields",
];

/// The interface-`extends` half, counted apart from the other migrated fields. Both names are
/// also in [`MIGRATED`] — this list only drives the `C9-HERITAGE` reading.
const GAP: [&str; 2] = ["members", "member_types"];

/// Empty since C10 migrated the last table (`shapes.*`); kept so the reading still prints a
/// deferred count instead of dropping the category.
const DEFERRED: [&str; 0] = [];

/// `rules/heritage.rs`'s ten rules, by [`ArktsRule::id`].
const HERITAGE_RULES: [&str; 10] = [
    "ts-interface-extend-same-prop",
    "ts-heritage-clauses",
    "ts-implements-missing",
    "arkts-extends-only-class",
    "ts-static-member-access",
    "ts-private-member-access",
    "ts-protected-member-access",
    "ts-constructor-implementation-missing",
    "arkts-no-untyped-obj-literals",
    "ts-enum-member",
];

fn corpus() -> Vec<PathBuf> {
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
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".ets") || name.ends_with(".ts"))
            {
                out.push(path);
            }
        }
    }
    let mut paths = Vec::new();
    walk(Path::new("fixtures"), &mut paths);
    paths.sort();
    paths
}

fn shape_label(shape: TypeShape) -> &'static str {
    match shape {
        TypeShape::Sequence => "Sequence",
        TypeShape::Indexable => "Indexable",
        TypeShape::Object => "Object",
        TypeShape::Unknown => "Unknown",
    }
}

fn sample<T: std::fmt::Debug>(value: &T) -> String {
    let printed = format!("{value:?}");
    if printed.len() <= 240 {
        printed
    } else {
        format!("{}…", &printed[..240])
    }
}

fn shapes_differ(
    typed: &HashMap<String, TypeShape>,
    oxc: &HashMap<String, TypeShape>,
    what: &str,
    out: &mut Vec<String>,
) {
    let keys: BTreeSet<&String> = typed.keys().chain(oxc.keys()).collect();
    for key in keys {
        let left = typed.get(key).copied();
        let right = oxc.get(key).copied();
        if left != right {
            out.push(format!(
                "{what}[{key}]: typed={} oxc={}",
                left.map(shape_label).unwrap_or("<none>"),
                right.map(shape_label).unwrap_or("<none>")
            ));
        }
    }
}

/// Every field that differs between two table sets, as `field: …` strings (field-name prefixed
/// so one line names the whole difference).
fn diff(typed: &DerivedTables, oxc: &DerivedTables) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    macro_rules! compare {
        ($name:literal, $typed:expr, $oxc:expr) => {
            if $typed != $oxc {
                out.push(format!(
                    "{}: typed={} oxc={}",
                    $name,
                    sample(&$typed),
                    sample(&$oxc)
                ));
            }
        };
    }
    compare!(
        "unannotated_fns",
        typed.unannotated_fns,
        oxc.unannotated_fns
    );
    compare!("instances", typed.instances, oxc.instances);
    compare!(
        "extended_classes",
        typed.extended_classes,
        oxc.extended_classes
    );
    compare!("fn_returns", typed.fn_returns, oxc.fn_returns);
    compare!("generic_arity", typed.generic_arity, oxc.generic_arity);
    compare!(
        "class_member_types",
        typed.class_member_types,
        oxc.class_member_types
    );
    compare!("class_names", typed.class_names, oxc.class_names);
    compare!("arity", typed.arity, oxc.arity);
    compare!(
        "optional_members",
        typed.optional_members,
        oxc.optional_members
    );
    compare!("argument_types", typed.argument_types, oxc.argument_types);
    compare!(
        "parameter_types",
        typed.parameter_types,
        oxc.parameter_types
    );
    compare!("array_elements", typed.array_elements, oxc.array_elements);
    compare!("enums", typed.enums, oxc.enums);
    compare!("any_locals", typed.any_locals, oxc.any_locals);
    compare!("merged_types", typed.merged_types, oxc.merged_types);
    compare!(
        "method_parameter_types",
        typed.method_parameter_types,
        oxc.method_parameter_types
    );
    compare!("members", typed.members, oxc.members);
    compare!("statics", typed.statics, oxc.statics);
    compare!("entries", typed.entries, oxc.entries);
    compare!("structs", typed.structs, oxc.structs);
    compare!("v2_classes", typed.v2_classes, oxc.v2_classes);
    compare!(
        "observed_v2_classes",
        typed.observed_v2_classes,
        oxc.observed_v2_classes
    );
    compare!(
        "module_functions",
        typed.module_functions,
        oxc.module_functions
    );
    compare!("member_types", typed.member_types, oxc.member_types);
    compare!(
        "private_members",
        typed.private_members,
        oxc.private_members
    );
    compare!(
        "protected_members",
        typed.protected_members,
        oxc.protected_members
    );
    shapes_differ(
        &typed.shapes.types,
        &oxc.shapes.types,
        "shapes.types",
        &mut out,
    );
    shapes_differ(
        &typed.shapes.values,
        &oxc.shapes.values,
        "shapes.values",
        &mut out,
    );
    let typed_fields = &typed.shapes.fields;
    let oxc_fields = &oxc.shapes.fields;
    let keys: BTreeSet<&String> = typed_fields.keys().chain(oxc_fields.keys()).collect();
    for key in keys {
        match (typed_fields.get(key), oxc_fields.get(key)) {
            (None, None) => {}
            (Some(left), Some(right)) => {
                shapes_differ(left, right, &format!("shapes.fields[{key}]"), &mut out)
            }
            (left, right) => out.push(format!(
                "shapes.fields[{key}]: typed={:?} oxc={:?}",
                left.map(|map| map.len()),
                right.map(|map| map.len())
            )),
        }
    }
    out
}

fn migrated_only(differences: &[String]) -> Vec<String> {
    differences
        .iter()
        .filter(|line| {
            let field = line.split(':').next().unwrap_or_default();
            let field = field.split('[').next().unwrap_or(field);
            MIGRATED.contains(&field)
        })
        .cloned()
        .collect()
}

fn gap_only(differences: &[String]) -> Vec<String> {
    differences
        .iter()
        .filter(|line| {
            let field = line.split(':').next().unwrap_or_default();
            GAP.contains(&field)
        })
        .cloned()
        .collect()
}

fn report(label: &str, differing: &[String]) -> usize {
    for line in differing.iter().take(5) {
        println!("{label}-DIFF {line}");
    }
    differing.len()
}

#[test]
fn the_syntax_arm_reads_the_same_tables_and_the_heritage_rules_answer_the_same() {
    let rules: Vec<&dyn ArktsRule> = RULES
        .iter()
        .chain(ETS_RULES.iter())
        .filter(|rule| HERITAGE_RULES.contains(&rule.id()))
        .copied()
        .collect();
    assert_eq!(rules.len(), HERITAGE_RULES.len(), "heritage rule set moved");

    let mut files = 0usize;
    let mut both = 0usize;
    let mut oxc_rejected = 0usize;
    let mut typed_unavailable = 0usize;
    let mut migrated_files: Vec<String> = Vec::new();
    let mut field_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut field_samples: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut syntax_arm_files: Vec<String> = Vec::new();
    let mut heritage_files: Vec<String> = Vec::new();
    let mut unclassified: Vec<String> = Vec::new();
    let mut rule_files = 0usize;
    let mut rule_differences: Vec<String> = Vec::new();
    let empty_out: Vec<crate::build::stage::ets_checker::Diagnostic> = Vec::new();
    let no_declarations: Vec<(String, String)> = Vec::new();

    for path in corpus() {
        let Ok(source) = fs::read_to_string(&path) else {
            continue;
        };
        files += 1;
        let display = path.display().to_string();
        let view = parser_view(&source);
        let allocator = Allocator::default();
        let parsed = Parser::new(
            &allocator,
            &view,
            SourceType::default().with_typescript(true),
        )
        .parse();
        if !parsed.errors.is_empty() {
            oxc_rejected += 1;
            continue;
        }
        both += 1;
        let oxc_tables = DerivedTables::from_program(&parsed.program, &source);
        let Some(typed_tables) = DerivedTables::from_tree(&source) else {
            typed_unavailable += 1;
            continue;
        };

        // 1. The typed base against the `oxc` base, field by field.
        let differences = diff(&typed_tables, &oxc_tables);
        let migrated = migrated_only(&differences);
        if !migrated.is_empty() {
            migrated_files.push(format!("{display}: {}", migrated[0]));
        }
        for line in &migrated {
            let field = line.split(':').next().unwrap_or_default();
            let field = field.split('[').next().unwrap_or(field).to_string();
            *field_counts.entry(field.clone()).or_default() += 1;
            let samples = field_samples.entry(field).or_default();
            if samples.len() < 3 {
                samples.push(format!("{display}: {line}"));
            }
        }

        for line in &differences {
            let field = line.split(':').next().unwrap_or_default();
            let field = field.split('[').next().unwrap_or(field);
            let known =
                MIGRATED.contains(&field) || GAP.contains(&field) || DEFERRED.contains(&field);
            if !known {
                unclassified.push(format!("{display}: {line}"));
            }
        }

        // 2. The interface-`extends` half, counted apart: `members` / `member_types` are also in
        //    `MIGRATED`, so a difference here already fails step 1; this count is what states
        //    the half on its own (`C9-HERITAGE`).
        let heritage = gap_only(&differences);
        if !heritage.is_empty() {
            heritage_files.push(display.clone());
        }

        // 3. The tables the syntax arm actually reads (typed, with `shapes` from `oxc`) against
        //    the `oxc` tables: all 29 fields.
        let line_index = LineIndex::new(&source);
        // The tables the syntax arm really reads, built by the production constructor.
        let arm_tables = DerivedTables::from_tree_with_oxc_shapes(&parsed.program, &source, &view);
        let arm_differences = diff(&arm_tables, &oxc_tables);
        if !arm_differences.is_empty() {
            syntax_arm_files.push(format!("{display}: {}", arm_differences[0]));
        }

        // 4. The ten heritage rules, once per base, in dispatch order.
        let oxc_ctx = CheckCtx {
            source: &source,
            fn_returns: &oxc_tables.fn_returns,
            class_names: &oxc_tables.class_names,
            instances: &oxc_tables.instances,
            private_members: &oxc_tables.private_members,
            protected_members: &oxc_tables.protected_members,
            out: empty_out.as_slice(),
            lints: true,
            declarations: no_declarations.as_slice(),
            line_index: &line_index,
        };
        let typed_ctx = CheckCtx {
            source: &source,
            fn_returns: &arm_tables.fn_returns,
            class_names: &arm_tables.class_names,
            instances: &arm_tables.instances,
            private_members: &arm_tables.private_members,
            protected_members: &arm_tables.protected_members,
            out: empty_out.as_slice(),
            lints: true,
            declarations: no_declarations.as_slice(),
            line_index: &line_index,
        };
        rule_files += 1;
        for rule in &rules {
            // `finish_diagnostics` sorts every rule's output by `(line, column, code)` before
            // printing, so the emission order inside one rule is not part of the console text
            // (the private / protected tables are `HashMap`s, and their iteration order is not
            // stable between two `HashMap` instances). Compare the sorted rows.
            let mut from_oxc = rule.check(&oxc_ctx);
            let mut from_typed = rule.check(&typed_ctx);
            from_oxc.sort();
            from_typed.sort();
            if from_oxc != from_typed {
                rule_differences.push(format!(
                    "{display} / {}: oxc={:?} typed={:?}",
                    rule.id(),
                    from_oxc,
                    from_typed
                ));
            }
        }
    }

    println!(
        "C9-TABLES files={files} both={both} oxc-rejected={oxc_rejected} \
         typed-unavailable={typed_unavailable}"
    );
    let migrated_differing = report("C9-TABLES", &migrated_files);
    for (field, count) in &field_counts {
        println!("C9-FIELD {field}: differing files={count}");
        for sample in field_samples.get(field).into_iter().flatten() {
            println!("C9-SAMPLE {sample}");
        }
    }
    println!(
        "C9-TABLES migrated-fields={} differ-files={migrated_differing} deferred-fields={}",
        MIGRATED.len(),
        DEFERRED.len()
    );
    let syntax_differing = report("C9-SYNTAX-ARM", &syntax_arm_files);
    println!("C9-SYNTAX-ARM fields=29 differ-files={syntax_differing}");
    let heritage_differing = report("C9-HERITAGE", &heritage_files);
    println!("C9-HERITAGE interface-extends files={heritage_differing}");
    let unclassified_differing = report("C9-UNCLASSIFIED", &unclassified);
    println!("C9-UNCLASSIFIED differ-files={unclassified_differing}");
    let rule_differing = report("C9-RULES", &rule_differences);
    println!(
        "C9-RULES files={rule_files} rules={} differ-files={rule_differing}",
        rules.len()
    );

    assert_eq!(typed_unavailable, 0, "有文件拿不到 typed 树（见上计数）");
    assert!(
        migrated_files.is_empty(),
        "typed 表与 oxc 表在 {} 个文件上不同（前 5 条见上）",
        migrated_files.len()
    );
    assert!(
        syntax_arm_files.is_empty(),
        "syntax 臂读到的表与 oxc 表在 {} 个文件上不同",
        syntax_arm_files.len()
    );
    assert!(
        unclassified.is_empty(),
        "有 {} 条差不在 migrated / gap / deferred 任何一类里",
        unclassified.len()
    );
    assert!(
        rule_differences.is_empty(),
        "heritage 规则两臂在 {} 处诊断不同",
        rule_differences.len()
    );
    assert!(both > 1500, "语料只有 {both} 个可解析文件，扫描没走到");
}
