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

use crate::aim::node as aim;
use oxc_span::Span;

/// Every `@Component` / `@ComponentV2` struct in `source`, in source order.
pub(crate) fn lower_components(source: &str) -> Result<Vec<aim::Component>, String> {
    let file = crate::build::lower::ets_component::read_component_file(source, &[])?;
    Ok(file.components.iter().map(|info| component_of(info, source)).collect())
}

fn component_of(
    info: &crate::build::stage::utils::ComponentInfo,
    source: &str,
) -> aim::Component {
    aim::Component {
        name: info.name.clone(),
        protocol: if info.is_v2 {
            aim::ComponentProtocol::V2
        } else {
            aim::ComponentProtocol::V1
        },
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
            .map(|field| state_field_of(field, source))
            .collect(),
        methods: Vec::new(),
        lifecycle: Vec::new(),
        build: None,
        span: span_at(
            anchor(source, info.declaration_offset, &info.name),
            info.name.len(),
        ),
    }
}

/// One decorated member, as the V1 skeleton sees it: the name, the type it was written with,
/// and the decorators that decide which backstore it becomes. The backstore and accessor are
/// left to the pass that knows the protocol, so this layer stays a faithful reading.
fn state_field_of(
    info: &crate::build::stage::utils::FieldInfo,
    source: &str,
) -> aim::StateField {
    let span = span_at(anchor(source, info.offset, &info.name), info.name.len());
    aim::StateField {
        name: info.name.clone(),
        type_annotation: info.type_text.as_ref().map(|text| aim::TypeAnnotation {
            raw: text.clone(),
            span,
        }),
        decorators: info
            .decorators
            .iter()
            .map(|name| aim::Decorator {
                name: name.clone(),
                arguments: Vec::new(),
                is_call: false,
                span,
            })
            .collect(),
        backstore: None,
        accessor: None,
        span,
    }
}

/// Where `name` actually starts, given the offset the parser recorded.
///
/// `FieldInfo::offset` and `ComponentInfo::declaration_offset` come from the masked text the
/// component reader builds, and that text can differ from the caller's source by a byte or
/// two. Anchoring on the name the caller also has keeps the span honest without hard-coding
/// the delta: search a small window around the hint, prefer the exact spelling.
fn anchor(source: &str, hint: usize, name: &str) -> usize {
    let from = hint.saturating_sub(4);
    let to = (hint + name.len() + 4).min(source.len());
    if from >= to {
        return hint;
    }
    source[from..to].find(name).map(|i| from + i).unwrap_or(hint)
}

fn span_at(offset: usize, len: usize) -> Span {
    Span::new(offset as u32, (offset + len) as u32)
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

    #[test]
    fn a_file_without_a_struct_has_no_components() {
        let source = "export function helper(): number { return 1; }\n";
        assert!(lower_components(source).expect("lower").is_empty());
    }
}
