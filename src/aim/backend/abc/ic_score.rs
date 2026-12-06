//! Criterion 1: the per-class id agreement of the `ItemContainer` algorithm against the
//! reference, measured **offline** on the reference's own referenced-item set.
//!
//! The口径 is `ABC-CREATION-LEDGER.md` §5.1: the input is the reference's set of referenced
//! items (so this judges *order*, not coverage); the prediction is the rank our container's
//! creation stamps give those items. The reference truth is read with the **existing** reader
//! (`AbcFile::method_region_index` is the shared table in id order) plus the signed-in
//! `actual.disasm` (`# STRING` / `# LITERALS` name the items at each offset). No new `.abc`
//! decoder is written.
//!
//! Run with `cargo test --lib -- --nocapture aim::backend::abc::ic_score`; it prints
//! `IC-SCORE S=… M=… L=… total=…` (agreement / mapped, per kind) and the coverage.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;

use super::item_container::ItemContainer;
use super::lower::{LowerReport, ProgramLowering};
use super::reader::AbcFile;
use super::writer::SkeletonProgram;
use crate::build::lower::ets2aim::frontend::legacy as frontend;

/// The fixture discovery helpers, restated from `lower::tests` (that module is private).
fn fixtures() -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir("fixtures") else {
        return Vec::new();
    };
    let mut cases: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    cases.sort();
    cases
        .into_iter()
        .filter(|c| {
            c.join("actual.ts").is_file()
                && c.join("actual/modules.abc").is_file()
                && c.join("actual/actual.disasm").is_file()
        })
        .collect()
}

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
            if let Some(p) = find_ets(&path, stem) {
                found.push(p);
            }
        } else if path.extension().is_some_and(|e| e == "ets")
            && path
                .file_stem()
                .is_some_and(|s| s.to_string_lossy() == stem)
        {
            found.push(path);
        }
    }
    found.sort();
    found.into_iter().next()
}

fn page_stem(case: &Path) -> Option<String> {
    let Ok(entries) = fs::read_dir(case.join("actual")) else {
        return None;
    };
    let mut pages: Vec<String> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "ts"))
        .filter_map(|p| {
            let stem = p.file_stem()?.to_string_lossy().into_owned();
            (stem != "actual").then_some(stem)
        })
        .collect();
    pages.sort();
    pages.into_iter().next()
}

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

fn project_sources(case: &Path) -> Vec<(PathBuf, String)> {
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
            } else if path.extension().is_some_and(|e| e == "ets") {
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
    let mut out = Vec::new();
    for file in files {
        let Ok(relative) = file.strip_prefix(&source_root) else {
            continue;
        };
        let record = format!(
            "{module}/src/main/ets/{}",
            relative
                .with_extension("")
                .to_string_lossy()
                .replace('\\', "/")
        );
        out.push((file, record));
    }
    out
}

/// Build the whole-module program in the sorted producer input list, without page-first reordering.
fn lower_fixture(case: &Path) -> Option<(SkeletonProgram, String, LowerReport)> {
    let record = record_of(case)?;
    let source = fs::read_to_string(case.join("actual.ts")).ok()?;
    let alloc = Allocator::default();
    let parsed = Parser::new(&alloc, &source, SourceType::ts()).parse();
    if parsed.panicked || !parsed.errors.is_empty() {
        return None;
    }
    let ctx = frontend::LowerCtx::new(&source);
    let aim_file = frontend::lower_program(&ctx, &parsed.program);
    let mut lowering = ProgramLowering::new();
    let mut page = Some(aim_file);
    for (path, source_record) in project_sources(case) {
        if source_record == record {
            let page_file = page.take()?;
            lowering.push(&page_file, &record).ok()?;
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let alloc = Allocator::default();
        let parsed = Parser::new(&alloc, &text, SourceType::ts()).parse();
        if parsed.panicked || !parsed.errors.is_empty() {
            continue;
        }
        let ctx = frontend::LowerCtx::new(&text);
        let other = frontend::lower_program(&ctx, &parsed.program);
        let _ = lowering.push(&other, &source_record);
    }
    if page.is_some() {
        return None;
    }
    let report = lowering.report().clone();
    Some((lowering.finish().program, record, report))
}

/// Parse the disasm `# STRING` section: `offset -> name`.
fn disasm_strings(disasm: &str) -> BTreeMap<u32, String> {
    let mut out = BTreeMap::new();
    let mut in_section = false;
    for line in disasm.lines() {
        if line.starts_with("# STRING") {
            in_section = true;
            continue;
        }
        if line.starts_with("# ") {
            in_section = false;
        }
        if !in_section {
            continue;
        }
        // [offset:0x868, name_value:UIAbility]
        let Some(rest) = line.strip_prefix("[offset:0x") else {
            continue;
        };
        let Some((off_hex, tail)) = rest.split_once(", name_value:") else {
            continue;
        };
        let Some(name) = tail.strip_suffix(']') else {
            continue;
        };
        if let Ok(off) = u32::from_str_radix(off_hex, 16) {
            out.insert(off, name.to_string());
        }
    }
    out
}

/// Parse the disasm `# LITERALS` section: `offset -> (string values, method names)`.
fn disasm_literals(disasm: &str) -> BTreeMap<u32, (Vec<String>, Vec<String>)> {
    let mut out = BTreeMap::new();
    let mut in_section = false;
    for line in disasm.lines() {
        if line.starts_with("# LITERALS") {
            in_section = true;
            continue;
        }
        if line.starts_with("# ") {
            in_section = false;
        }
        if !in_section {
            continue;
        }
        // <idx> 0x<offset> { ... }
        let Some(rest) = line.split_once(" 0x") else {
            continue;
        };
        let Some((off_hex, _content)) = rest.1.split_once(' ') else {
            continue;
        };
        let Ok(off) = u32::from_str_radix(off_hex, 16) else {
            continue;
        };
        let mut strings = Vec::new();
        let mut methods = Vec::new();
        let mut scan = line;
        while let Some(pos) = scan.find("string:\"") {
            let after = &scan[pos + 8..];
            if let Some(end) = after.find('"') {
                strings.push(after[..end].to_string());
                scan = &after[end + 1..];
            } else {
                break;
            }
        }
        let mut scan = line;
        while let Some(pos) = scan.find("method:") {
            let after = &scan[pos + 7..];
            let end = after.find([',', ']']).unwrap_or(after.len());
            methods.push(after[..end].trim().to_string());
            scan = &after[end..];
        }
        out.insert(off, (strings, methods));
    }
    out
}

/// Parse the disasm `# LITERALS` section for the `[count, (name, slot)...]` shape.
///
/// `AddLexicalVarNamesForDebugInfo` (`es2panda/compiler/core/pandagen.cpp:314-327`) writes one
/// `i32` count and then one `(string, i32)` pair per lexical variable, so the shape is
/// recognisable by its alternating element kinds and by its count matching the number of pairs.
/// Returns `offset -> the names, in slot order`.
fn disasm_scope_info(disasm: &str) -> BTreeMap<u32, Vec<String>> {
    let mut out = BTreeMap::new();
    let mut in_section = false;
    for line in disasm.lines() {
        if line.starts_with("# LITERALS") {
            in_section = true;
            continue;
        }
        if line.starts_with("# ") {
            in_section = false;
        }
        if !in_section {
            continue;
        }
        let Some(rest) = line.split_once(" 0x") else {
            continue;
        };
        let Some((off_hex, content)) = rest.1.split_once(' ') else {
            continue;
        };
        let Ok(off) = u32::from_str_radix(off_hex, 16) else {
            continue;
        };
        let Some(open) = content.find('[') else {
            continue;
        };
        let Some(close) = content.rfind(']') else {
            continue;
        };
        let body = &content[open + 1..close];
        let mut elements: Vec<&str> = Vec::new();
        for element in body.split(", ") {
            let element = element.trim().trim_end_matches(',');
            if !element.is_empty() {
                elements.push(element);
            }
        }
        if elements.len() < 3 || elements.len() % 2 == 0 {
            continue;
        }
        let Some(count) = elements[0].strip_prefix("i32:") else {
            continue;
        };
        let Ok(count) = count.parse::<usize>() else {
            continue;
        };
        if count * 2 + 1 != elements.len() {
            continue;
        }
        let mut names = Vec::new();
        let mut ok = true;
        for pair in elements[1..].chunks(2) {
            let Some(name) = pair[0]
                .strip_prefix("string:\"")
                .and_then(|rest| rest.strip_suffix('\"'))
            else {
                ok = false;
                break;
            };
            if pair[1].strip_prefix("i32:").is_none() {
                ok = false;
                break;
            }
            names.push(name.to_string());
        }
        if ok {
            out.insert(off, names);
        }
    }
    out
}

/// The eight-fixture method result used the measured producer program order. Apply that same
/// reference class-offset order here instead of treating our historical page-first test driver
/// or a path sort as the producer's merge list.
fn apply_reference_program_order(program: &mut SkeletonProgram, real: &AbcFile) {
    let Ok(classes) = real.class_items() else {
        return;
    };
    let mut ordered = Vec::new();
    for class in classes {
        let record = class.name_str();
        if let Some(position) = program.units.iter().position(|unit| unit.record == record) {
            ordered.push(position);
        }
    }
    let mut used = std::collections::BTreeSet::new();
    let mut units = Vec::new();
    for index in ordered {
        if used.insert(index) {
            units.push(program.units[index].clone());
        }
    }
    for (index, unit) in program.units.iter().enumerate() {
        if !used.contains(&index) {
            units.push(unit.clone());
        }
    }
    for (ordinal, unit) in units.iter_mut().enumerate() {
        unit.program_ordinal = ordinal;
        for event in &mut unit.string_events {
            event.program = ordinal;
        }
        for event in &mut unit.literal_events {
            event.program_ordinal = ordinal;
        }
    }
    program.units = units;
}

#[derive(Default)]
struct Tally {
    mapped: [usize; 3],
    agree: [usize; 3],
    abs_agree: [usize; 3],
    total: [usize; 3],
}

#[test]
fn item_container_id_agreement_against_the_reference() {
    let cases = fixtures();
    if cases.is_empty() {
        println!("IC-SCORE no fixture carries actual.ts + modules.abc + actual.disasm -- skipped");
        return;
    }
    let mut tally = Tally::default();
    let mut fixtures_scored = 0usize;
    let mut fixtures_full = 0usize;
    let mut method_relative = (0usize, 0usize);
    let mut eventflow_method_relative = (0usize, 0usize);
    // Coverage denominator completeness: how many entries the reference's shared table holds
    // in total, and how many of them no kind (string / method / literal array) claims. Those
    // are printed, not scored: an entry the harness cannot name cannot be matched by anything.
    let mut index_total = 0usize;
    let mut unclassified = 0usize;
    // The lexical-var (scope-info) gap: how many reference literals of that shape the shared
    // index holds, how many of them our signature table can name, and how many env decisions
    // the bodies took. Printed, not scored.
    let mut scope_info_in_index = 0usize;
    let mut scope_info_matched = 0usize;
    let mut lex_envs = 0usize;
    let mut lex_refused: BTreeMap<&'static str, usize> = BTreeMap::new();
    for case in &cases {
        let Some((mut program, _record, lower_report)) = lower_fixture(case) else {
            continue;
        };
        lex_envs += lower_report.lex_envs;
        for (reason, count) in &lower_report.lex_refused {
            *lex_refused.entry(reason).or_default() += count;
        }
        let Ok(real_bytes) = fs::read(case.join("actual/modules.abc")) else {
            continue;
        };
        let Ok(real) = AbcFile::parse(&real_bytes) else {
            continue;
        };
        apply_reference_program_order(&mut program, &real);
        let container = ItemContainer::build(&program);
        let Ok(disasm) = fs::read_to_string(case.join("actual/actual.disasm")) else {
            continue;
        };
        let strings = disasm_strings(&disasm);
        let literals = disasm_literals(&disasm);
        let scope_info = disasm_scope_info(&disasm);
        // Method offsets -> filed name, from the existing reader.
        let mut methods: BTreeMap<u32, (String, String)> = BTreeMap::new();
        if let Ok(classes) = real.class_items() {
            for class in &classes {
                for method in &class.methods {
                    if let (Some(owner), Some(name)) =
                        (Some(class.name_str()), real.name_at(method.name_off))
                    {
                        methods.insert(method.offset, (owner, name));
                    }
                }
            }
        }
        // Our literal signatures -> index, for matching reference literals by content.
        let mut our_literal_sig: BTreeMap<(Vec<String>, Vec<String>), usize> = BTreeMap::new();
        for (index, literal) in program.literals.iter().enumerate() {
            our_literal_sig
                .entry((literal.names(), literal.methods()))
                .or_insert(index);
        }

        // Walk the reference shared table in id order, classify each offset, get our layout rank.
        index_total += real.method_region_index.len();
        let mut per_kind_total = [0usize; 3];
        let mut covered = [0usize; 3];
        let mut agree = [0usize; 3];
        let mut abs_agree = [0usize; 3];
        // First pass: collect (kind, layout order, ref_id) for mapped items.
        let mut entries: Vec<(usize, u32, usize)> = Vec::new();
        for (ref_id, &offset) in real.method_region_index.iter().enumerate() {
            let (kind, order) = if let Some(name) = strings.get(&offset) {
                (0usize, container.order_of_text(name))
            } else if let Some((owner, name)) = methods.get(&offset) {
                (1usize, container.order_of_method(owner, name))
            } else if let Some((s, m)) = literals.get(&offset) {
                let sig = (s.clone(), m.clone());
                if scope_info.contains_key(&offset) {
                    scope_info_in_index += 1;
                    if our_literal_sig.contains_key(&sig) {
                        scope_info_matched += 1;
                    }
                }
                (
                    2usize,
                    our_literal_sig
                        .get(&sig)
                        .and_then(|&i| container.order_of_literal(i)),
                )
            } else {
                unclassified += 1;
                continue;
            };
            per_kind_total[kind] += 1;
            if let Some(order) = order {
                covered[kind] += 1;
                entries.push((kind, order, ref_id));
            }
        }
        // Diagnostic decomposition: rank methods only among methods, matching the
        // ABC-EVENTFLOW 84/84 criterion. This does not feed any ordering decision.
        let method_entries: Vec<(u32, usize)> = entries
            .iter()
            .filter(|(kind, _, _)| *kind == 1)
            .map(|(_, order, ref_id)| (*order, *ref_id))
            .collect();
        let mut method_orders: Vec<u32> = method_entries.iter().map(|(order, _)| *order).collect();
        method_orders.sort_unstable();
        method_orders.dedup();
        let mut methods_by_ref = method_entries.clone();
        methods_by_ref.sort_by_key(|(_, ref_id)| *ref_id);
        let method_agree = methods_by_ref
            .iter()
            .enumerate()
            .filter(|(rank, (order, _))| {
                method_orders
                    .iter()
                    .position(|candidate| candidate == order)
                    == Some(*rank)
            })
            .count();
        method_relative.0 += method_agree;
        method_relative.1 += method_entries.len();
        if matches!(
            case.file_name().and_then(|name| name.to_str()),
            Some(
                "class-before-struct"
                    | "component-attribute-ok"
                    | "concurrent-function"
                    | "declare-interface-merge"
                    | "try-catch-finally"
                    | "v2-member-order"
                    | "v2-static-member"
                    | "visual-page"
            )
        ) {
            eventflow_method_relative.0 += method_agree;
            eventflow_method_relative.1 += method_entries.len();
        }

        // Predicted id = rank of the layout position among the mapped entries.
        let mut orders: Vec<u32> = entries.iter().map(|&(_, order, _)| order).collect();
        orders.sort_unstable();
        orders.dedup();
        let rank = |order: u32| {
            orders
                .iter()
                .position(|&candidate| candidate == order)
                .unwrap_or(0)
        };
        // Absolute口径 (comparable with the ledger): predicted rank == the true id.
        for &(kind, order, ref_id) in &entries {
            if rank(order) == ref_id {
                abs_agree[kind] += 1;
            }
        }
        // Pure-order口径: sort the mapped entries by true id, so the position is the reference
        // rank *among the mapped subset*. This removes the coverage shift (unmapped items occupy
        // reference id slots our ranking cannot see) and compares order on the items both place.
        let mut by_ref: Vec<(usize, u32, usize)> = entries.clone();
        by_ref.sort_by_key(|&(_, _, ref_id)| ref_id);
        for (ref_rank, &(kind, order, _)) in by_ref.iter().enumerate() {
            if rank(order) == ref_rank {
                agree[kind] += 1;
            }
        }
        for k in 0..3 {
            tally.mapped[k] += covered[k];
            tally.agree[k] += agree[k];
            tally.abs_agree[k] += abs_agree[k];
            tally.total[k] += per_kind_total[k];
        }
        fixtures_scored += 1;
        if agree.iter().sum::<usize>() == entries.len() && !entries.is_empty() {
            fixtures_full += 1;
        }
    }
    let sum = |a: &[usize; 3]| a.iter().sum::<usize>();
    // `order` = pure-order agreement on the mapped subset (relative rank); `abs` = absolute-id
    // agreement (predicted rank == true id, the ledger's口径); `mapped/total` = coverage.
    println!(
        "IC-SCORE fixtures={fixtures_scored} full={fixtures_full} mapped={}/{}",
        sum(&tally.mapped),
        sum(&tally.total),
    );
    println!(
        "IC-SCORE order S={}/{} M={}/{} L={}/{} total={}/{}",
        tally.agree[0],
        tally.mapped[0],
        tally.agree[1],
        tally.mapped[1],
        tally.agree[2],
        tally.mapped[2],
        sum(&tally.agree),
        sum(&tally.mapped),
    );
    println!("IC-SCORE index_total={index_total} unclassified={unclassified}");
    println!(
        "IC-SCOPE scopeinfo_in_index={scope_info_in_index} matched={scope_info_matched} \
         our_scopeinfo_literals={lex_envs} refused={lex_refused:?}"
    );
    println!(
        "IC-SCORE method-relative all={}/{} eventflow8={}/{}",
        method_relative.0,
        method_relative.1,
        eventflow_method_relative.0,
        eventflow_method_relative.1,
    );
    println!(
        "IC-SCORE abs S={}/{} M={}/{} L={}/{} total={}/{}",
        tally.abs_agree[0],
        tally.total[0],
        tally.abs_agree[1],
        tally.total[1],
        tally.abs_agree[2],
        tally.total[2],
        sum(&tally.abs_agree),
        sum(&tally.total),
    );
}
