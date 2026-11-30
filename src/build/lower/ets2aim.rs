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
    Ok(file.components.iter().map(component_of).collect())
}

fn component_of(info: &crate::build::stage::utils::ComponentInfo) -> aim::Component {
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
        fields: Vec::new(),
        methods: Vec::new(),
        lifecycle: Vec::new(),
        build: None,
        span: Span::new(
            info.declaration_offset as u32,
            (info.declaration_offset + info.name.len()) as u32,
        ),
    }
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
    fn a_file_without_a_struct_has_no_components() {
        let source = "export function helper(): number { return 1; }\n";
        assert!(lower_components(source).expect("lower").is_empty());
    }
}
