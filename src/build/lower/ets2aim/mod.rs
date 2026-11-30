//! ets2aim: the Ets front end -- `.ets` source into AIM.
//!
//! `aim` must not depend on `build` (`ADR-aim.md` §7), so everything Ets-specific lives here:
//! this module reads the source with `read_component_file` -- the one place that knows how to
//! make `.ets` parseable (mask the decorators, `struct` to `class`, rewrite child blocks) --
//! and turns its `ComponentInfo` list into `aim::Component` nodes. Another source language gets
//! its own front end producing the same nodes; nothing below `aim` changes.
//!
//! This is the first slice. The node carries the platform facts (`is_entry`, `is_dialog`,
//! `is_reusable`, where the declaration stood); its members and `build()` body follow, one
//! pass at a time, in the order `ADR-aim.md` §8 lays out.

pub(super) mod build;
pub(super) mod lifecycle;
pub(super) mod members;

use crate::aim::node as aim;
use oxc_span::Span;

/// Every `@Component` / `@ComponentV2` struct in `source`, in source order.
pub(crate) fn lower_components(source: &str) -> Result<Vec<aim::Component>, String> {
    let file = crate::build::lower::ets_component::read_component_file(source, &[])?;
    Ok(file
        .components
        .iter()
        .map(|info| component_of(info, source))
        .collect())
}

fn component_of(info: &crate::build::stage::utils::ComponentInfo, source: &str) -> aim::Component {
    let protocol = if info.is_v2 {
        aim::ComponentProtocol::V2
    } else {
        aim::ComponentProtocol::V1
    };
    aim::Component {
        name: info.name.clone(),
        protocol,
        is_entry: info.is_entry,
        is_dialog: info.is_dialog,
        is_reusable: info.is_reusable,
        declaration_offset: info.declaration_offset,
        // Filled by the passes that follow: the node exists before its body does.
        decorators: Vec::new(),
        // A static member is not state: the reference pushes its declaration through
        // untouched, so it never becomes a backstore or a `_Params` member.
        fields: info
            .fields
            .iter()
            .filter(|field| !field.is_static)
            .map(|field| members::state_field_of(field, source))
            .collect(),
        methods: Vec::new(),
        lifecycle: lifecycle::lifecycle_of(info, protocol, source),
        build: build::frame_of(info, source),
        span: span_at(
            anchor(source, info.declaration_offset, &info.name),
            info.name.len(),
        ),
    }
}

/// Where `name` actually starts, given the offset the parser recorded.
///
/// `FieldInfo::offset` and `ComponentInfo::declaration_offset` come from the masked text the
/// component reader builds, and that text can differ from the caller's source by a byte or
/// two. Anchoring on the name the caller also has keeps the span honest without hard-coding
/// the delta: search a small window around the hint, prefer the exact spelling.
pub(super) fn anchor(source: &str, hint: usize, name: &str) -> usize {
    let mut from = hint.saturating_sub(4);
    let mut to = (hint + name.len() + 4).min(source.len());
    // The window is a byte range but the source is not: a hint that lands inside a multi-byte
    // character would make the slice panic (measured: `'框'` at bytes 2331..2334 of a real
    // `.ets`, hint 2333). Walk both edges to a boundary, then search; a window that cannot be
    // made valid falls back to the hint, which is no worse than not anchoring at all.
    while from < to && !source.is_char_boundary(from) {
        from += 1;
    }
    while to > from && !source.is_char_boundary(to) {
        to -= 1;
    }
    if from >= to {
        return hint;
    }
    source[from..to]
        .find(name)
        .map(|i| from + i)
        .unwrap_or(hint)
}

pub(super) fn span_at(offset: usize, len: usize) -> Span {
    Span::new(offset as u32, (offset + len) as u32)
}

/// A whole `.ets` file as AIM: the statements the TS parser can already see, plus the
/// components only this front end knows about.
///
/// The source is read twice on purpose. `read_component_file` masks it into parseable
/// TypeScript; that same masked text is what `aim::frontend::lower_program` lowers. Doing it
/// this way means the statement half of a `.ets` file goes through exactly the code the round-
/// trip gate already holds to 1541 fixtures, instead of a second implementation.
pub(crate) fn lower_file(source: &str) -> Result<aim::AimFile, String> {
    let components = lower_components(source)?;
    // The same three-step mask `read_component_file` applies, stopping before it reads the
    // components: `AimFile` needs the masked text itself, and `ComponentFile` does not carry
    // it (its doc comment says `prepared`, the struct has no such field).
    let masked = crate::build::ets::mask::mask_builder_decorators_with_locals(source).source;
    let masked = crate::build::ets::children::rewrite_builders(
        &crate::build::ets::preprocess::preprocess(&masked),
        &[],
    );
    let allocator = oxc_allocator::Allocator::default();
    let parsed = oxc_parser::Parser::new(&allocator, &masked, oxc_span::SourceType::ts()).parse();
    let ctx = crate::aim::frontend::LowerCtx::new(&masked);
    let mut file = crate::aim::frontend::lower_program(&ctx, &parsed.program);
    file.components = components;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_struct_is_a_v1_component_at_its_declaration() {
        let source = "\
@Component
struct Probe {
  build() {
    Column() {}
  }
}
";
        let components = lower_components(source).expect("lower");
        assert_eq!(components.len(), 1, "one component");
        let probe = &components[0];
        assert_eq!(probe.name, "Probe");
        assert!(matches!(probe.protocol, aim::ComponentProtocol::V1));
        assert!(!probe.is_entry);
        assert!(!probe.is_dialog);
        assert!(!probe.is_reusable);
        // The declaration offset is where the decorators start, so the class can stand there.
        assert_eq!(
            &source[probe.declaration_offset..probe.declaration_offset + 5],
            "@Comp"
        );
    }

    #[test]
    fn entry_and_v2_are_reported_apart_from_v1() {
        let source = "\
@Entry
@Component
struct Page {
  build() {
    Column() {}
  }
}

@ComponentV2
struct Quiet {
  build() {
    Column() {}
  }
}
";
        let components = lower_components(source).expect("lower");
        assert_eq!(components.len(), 2, "two components");
        assert_eq!(components[0].name, "Page");
        assert!(components[0].is_entry);
        assert!(matches!(components[0].protocol, aim::ComponentProtocol::V1));
        assert_eq!(components[1].name, "Quiet");
        assert!(!components[1].is_entry);
        assert!(matches!(components[1].protocol, aim::ComponentProtocol::V2));
    }

    #[test]
    fn a_decorated_member_carries_its_name_type_and_decorators() {
        let source = "\
@Entry
@Component
struct Page {
  @State count: number = 0;
  @Prop label: string = '';
  plain: number = 1;
  static shared: number = 2;
  build() {
    Column() {}
  }
}
";
        let components = lower_components(source).expect("lower");
        let page = &components[0];
        let names: Vec<&str> = page.fields.iter().map(|f| f.name.as_str()).collect();
        // Static members are not state, so `shared` is absent.
        assert_eq!(names, vec!["count", "label", "plain"]);

        let count = &page.fields[0];
        assert_eq!(count.name, "count");
        assert_eq!(
            count.type_annotation.as_ref().map(|t| t.raw.as_str()),
            Some("number")
        );
        let decorators: Vec<&str> = count.decorators.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(decorators, vec!["State"]);
        // The span points at the member's own name, so a later pass can place an accessor.
        assert_eq!(
            &source[count.span.start as usize..count.span.end as usize],
            "count"
        );

        // A member with no decorator still appears: it becomes a plain field declaration.
        assert!(page.fields[2].decorators.is_empty());
    }

    /// The whole file, not just its components: a `.ets` source becomes an `AimFile` whose
    /// statements went through the same lowering the round-trip gate holds, plus the component
    /// the TS front end cannot see.
    #[test]
    fn a_file_carries_both_its_statements_and_its_component() {
        let source = "\
const helper: number = 1;

@Entry
@Component
struct Page {
  @State count: number = 0;
  build() {
    Column() {}
  }
}
";
        let file = lower_file(source).expect("lower");
        assert_eq!(file.components.len(), 1, "one component");
        assert_eq!(file.components[0].name, "Page");
        assert!(file.components[0].is_entry);
        assert_eq!(file.components[0].fields.len(), 1, "one state member");
        // The statement half survives: a `.ets` file is TypeScript with a struct in it.
        assert!(
            !file.statements.is_empty(),
            "the declaration lowered into statements"
        );
    }

    /// Prints what the existing emitter produces for one fixture, so the target shape of
    /// `print_component` is read from output rather than inferred from its code.
    #[test]
    #[ignore = "diagnostic: prints the emitter's output for one fixture"]
    fn dump_the_emitter_output_for_a_fixture() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/import-reexport");
        let source = std::fs::read_to_string(dir.join("input.ets")).expect("input.ets");
        let opts = crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        let out = crate::build::lower::ets_component::expand_component_file(&source, &opts)
            .expect("expand");
        println!("=== source ===\n{source}\n=== emitted ===\n{out}");
    }

    /// The generated header must match the emitter's own for the same struct.
    ///
    /// Read against the real output rather than against a hand-written expectation: the
    /// emitter's class header and field list for `PlainChildPassed` are the target.
    #[test]
    fn a_v2_component_header_matches_the_emitter() {
        let source = "\
@ComponentV2
struct PlainChildPassed {
  plain: number = 0;

  build() {
    Column() {}
  }
}
";
        let component = lower_components(source).expect("lower").remove(0);
        let printed = crate::aim::backend::component::print_component_text(&component, source);
        assert_eq!(
            printed,
            "class PlainChildPassed extends ViewV2 {\n\
             \tconstructor(parent, params, __localStorage, elmtId = -1, paramsLambda, extraInfo) {\n\
             \t\tsuper(parent, elmtId, extraInfo);\n\
             \t\tthis.plain = 0;\n\
             \t\tthis.finalizeConstruction();\n\
             \t}\n\
             \tpublic resetStateVarsOnReuse(params: Object): void {}\n\
             \tplain: number;\n\
             \tinitialRender() {\n\
             \t\tthis.observeComponentCreation2((elmtId, isInitialRender) => {\n\
             \t\t\tColumn.create();\n\
             \t\t}, Column);\n\
             \t\tColumn.pop();\n\
             \t}\n\
             \trerender() {\n\
             \t\tthis.updateDirtyElements();\n\
             \t}\n\
             }\n"
        );
    }

    #[test]
    fn a_v2_local_member_keeps_its_decorator() {
        let source = "\
@ComponentV2
struct Page {
  @Local count: number = 0;

  build() {
    Column() {}
  }
}
";
        let component = lower_components(source).expect("lower").remove(0);
        let printed = crate::aim::backend::component::print_component_text(&component, source);
        assert_eq!(
            printed,
            "class Page extends ViewV2 {\n\
             \tconstructor(parent, params, __localStorage, elmtId = -1, paramsLambda, extraInfo) {\n\
             \t\tsuper(parent, elmtId, extraInfo);\n\
             \t\tthis.count = 0;\n\
             \t\tthis.finalizeConstruction();\n\
             \t}\n\
             \tpublic resetStateVarsOnReuse(params: Object): void {}\n\
             \t@Local count: number;\n\
             \tinitialRender() {\n\
             \t\tthis.observeComponentCreation2((elmtId, isInitialRender) => {\n\
             \t\t\tColumn.create();\n\
             \t\t}, Column);\n\
             \t\tColumn.pop();\n\
             \t}\n\
             \trerender() {\n\
             \t\tthis.updateDirtyElements();\n\
             \t}\n\
             }\n"
        );
    }

    /// The whole skeleton against the emitter's own text for the same struct.
    ///
    /// `initialRender` is compared as a marker rather than as content: the printer does not
    /// write that body yet, so the assertion holds everything around it and says so.
    #[test]
    fn the_printed_skeleton_matches_the_emitter_apart_from_the_render_body() {
        let source = "\
@ComponentV2
struct PlainChildPassed {
  plain: number = 0;

  build() {
    Column() {}
  }
}
";
        let opts = crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        // The same source through both paths: the emitter's expansion and the AIM printer, so
        // the comparison is the same struct and not two files that happen to look alike.
        let emitted = crate::build::lower::ets_component::expand_component_file(source, &opts)
            .expect("expand");
        // The emitter's own class block for this struct, up to its render body.
        let head = emitted
            .split("class PlainChildPassed extends ViewV2 {")
            .nth(1)
            .expect("the class block");
        let expected = head.split("\tinitialRender()").next().expect("the head");

        let component = lower_components(source).expect("lower").remove(0);
        let printed = crate::aim::backend::component::print_component_text(&component, source);
        let actual = printed
            .split("class PlainChildPassed extends ViewV2 {")
            .nth(1)
            .expect("the printed block");
        // Both sides stop where the render body starts: the constructor and the member
        // declarations are what the printer covers, and `initialRender` is still the existing
        // emitter's.
        let actual = actual
            .split("\tinitialRender()")
            .next()
            .expect("the printed head");
        // The emitter's slice stops before `initialRender`, so it has no closing brace; drop
        // the printer's so both sides cover the same members.
        let actual = actual.strip_suffix("}\n").unwrap_or(actual);
        assert_eq!(actual, expected, "skeleton before initialRender");
    }

    /// How far the printed skeleton gets across every fixture.
    ///
    /// This is a measurement, not a gate: it reports how many components print identically to
    /// the emitter and lists the first differing one. The number is the coverage of the
    /// current slice -- one frame, no control flow -- against the whole corpus.
    #[test]
    #[ignore = "measurement: run with --ignored to see coverage"]
    fn how_many_fixture_components_print_identically() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let opts = crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        let mut total = 0usize;
        let mut identical = 0usize;
        let mut first_difference = String::new();
        for entry in std::fs::read_dir(&root).expect("fixtures") {
            let Ok(entry) = entry else { continue };
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let Ok(files) = std::fs::read_dir(&dir) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                if path.extension().and_then(|e| e.to_str()) != Some("ets") {
                    continue;
                }
                let Ok(source) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let Ok(components) = lower_components(&source) else {
                    continue;
                };
                if components.is_empty() {
                    continue;
                }
                let Ok(emitted) =
                    crate::build::lower::ets_component::expand_component_file(&source, &opts)
                else {
                    continue;
                };
                for component in &components {
                    total += 1;
                    let printed =
                        crate::aim::backend::component::print_component_text(component, &source);
                    let marker = format!("class {} extends ", component.name);
                    let Some(theirs) = emitted.split(&marker).nth(1) else {
                        continue;
                    };
                    // The class block ends at `\n}` and the newline after it belongs to the
                    // block: stopping at `end + 2` left the printer one byte longer than the
                    // emitter for every component, which read as "nothing matches".
                    let theirs = match theirs.find("\n}\n") {
                        Some(end) => &theirs[..(end + 3).min(theirs.len())],
                        None => continue,
                    };
                    let ours = match printed.split(&marker).nth(1) {
                        Some(rest) => rest,
                        None => continue,
                    };
                    if ours == theirs {
                        identical += 1;
                    } else if first_difference.is_empty() {
                        let name = &component.name;
                        first_difference = format!(
                            "{}::{name}\n  aim:     {ours:?}\n  emitter: {theirs:?}",
                            dir.file_name().unwrap().to_string_lossy()
                        );
                    }
                }
            }
        }
        eprintln!("{identical}/{total} components print identically");
        if !first_difference.is_empty() {
            eprintln!("first difference:\n{first_difference}");
        }
    }

    #[test]
    fn a_file_without_a_struct_has_no_components() {
        let source = "export function helper(): number { return 1; }\n";
        assert!(lower_components(source).expect("lower").is_empty());
    }
}
