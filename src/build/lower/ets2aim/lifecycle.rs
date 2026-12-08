//! The lifecycle pass: the members a component derives from its protocol.
//!
//! `stage/process_component_class.rs` (`emit_v1_class`) and
//! `stage/process_struct_componentV2.rs` (`emit_v2_class`) write a fixed sequence of protocol
//! members around the struct's own body. This pass reads the same conditions and records the
//! sequence as `aim::LifecycleMember`, so `aim2abc` prints the members without knowing which
//! source language produced the component.
//!
//! The list is the order the reference writes them in, which is not the order the names appear
//! in any document: the V2 reuse resets (`resetParam` / `resetConsumer` / `resetComputed`) are
//! calls *inside* `resetStateVarsOnReuse`, they sort by source offset against one another, and
//! `resetMonitorsOnReuse` is appended after them (`process_struct_componentV2.rs:132-157`). So
//! one entry is one thing the emitted class says at one place: a member declaration where the
//! reference declares one, a call where it only calls. The body of each is left to the pass that
//! owns the statements, exactly as `members.rs` leaves `backstore` to the protocol pass.
//!
//! Two gates are project-wide rather than per struct and are read from where the emitters read
//! them:
//!
//! * `resetStateVarsOnReuse` on a **V1** struct is a compatible-version gate, not a
//!   `@Reusable` one (`process_component_class.rs:1098-1108`): at `compatibleSdkVersion >= 26`
//!   every V1 component gets the member, reused or not.
//! * `updateRecycleElmtId` is the `@Reusable`-only half (`process_component_class.rs:1084-1095`),
//!   and it is independent of that version gate.

use crate::aim::node as aim;
use crate::build::stage::utils::{ComponentInfo, FieldInfo};

use super::{anchor, span_at};

/// The lifecycle members of one component, in the order the emitter writes them.
///
/// `protocol` is the caller's decision (`process_component_class.rs` takes the same one through
/// `utils::protocol_for`), so a front end that already knows the protocol does not have to
/// re-derive it from the decorators.
pub(super) fn lifecycle_of(
    info: &ComponentInfo,
    protocol: aim::ComponentProtocol,
    source: &str,
) -> Vec<aim::LifecycleMember> {
    // The members are synthesized: the reference declares them beside the struct, so their span
    // is the struct's. `anchor` resolves the byte delta the masked text introduces, which is the
    // same value `component_of` gives `Component::span`.
    let span = span_at(
        anchor(source, info.declaration_offset, &info.name),
        info.name.len(),
    );
    kinds_of(
        info,
        protocol,
        crate::build::ets::api_available::uses_recycle_render_stack(),
    )
    .into_iter()
    .map(|kind| aim::LifecycleMember {
        kind,
        // Filled by the pass that owns the statements: a V1 member's body is derived from the
        // members' backstores, a V2 reset from their keys and initializers.
        body: None,
        span,
    })
    .collect()
}

/// The kinds, with the project-wide reuse gate handed in instead of read, so the decision is
/// testable without a thread-local.
fn kinds_of(
    info: &ComponentInfo,
    protocol: aim::ComponentProtocol,
    reuse_hook: bool,
) -> Vec<aim::LifecycleKind> {
    match protocol {
        aim::ComponentProtocol::V1 => v1_kinds(info.is_reusable, reuse_hook),
        aim::ComponentProtocol::V2 => v2_kinds(info),
    }
}

/// `emit_v1_class`'s members (`process_component_class.rs:1068-1108`).
///
/// The first four are unconditional: `setInitiallyProvidedValue` (`emit_v1_initial_params`) and
/// `updateStateVars` (`emit_v1_update_state_vars`) are written for every V1 struct, and so are
/// `purgeVariableDependenciesOnElmtId` and `aboutToBeDeleted`, whose bodies are just empty lists
/// when the struct declares no decorator that makes a backstore.
fn v1_kinds(is_reusable: bool, reuse_hook: bool) -> Vec<aim::LifecycleKind> {
    let mut kinds = vec![
        aim::LifecycleKind::SetInitiallyProvidedValue,
        aim::LifecycleKind::UpdateStateVars,
        aim::LifecycleKind::PurgeVariableDependenciesOnElmtId,
        aim::LifecycleKind::AboutToBeDeleted,
    ];
    // `addDeleteParamsFunc(…, true)` → `createRecycleElmt`: `@Reusable` only.
    if is_reusable {
        kinds.push(aim::LifecycleKind::UpdateRecycleElmtId);
    }
    // `createResetStateVarsOnReuseForV1`: every V1 component at the point release, `@Reusable` or
    // not, and written after the members and `rerender`.
    if reuse_hook {
        kinds.push(aim::LifecycleKind::ResetStateVarsOnReuse);
    }
    kinds
}

/// `emit_v2_class`'s members (`process_struct_componentV2.rs:53-81`).
///
/// V2 has no `setInitiallyProvidedValue`, no `purgeVariableDependenciesOnElmtId` and no
/// `aboutToBeDeleted` — the base class observes the members, so they keep their decorators and
/// the class carries none of the V1 scaffolding (`process_struct_componentV2.rs:30-35`).
fn v2_kinds(info: &ComponentInfo) -> Vec<aim::LifecycleKind> {
    let mut kinds: Vec<aim::LifecycleKind> = Vec::new();
    // `this.initParam(name, …)` stands in the constructor, one per `@Param` member, in member
    // order (`process_struct_componentV2.rs:103-107`).
    let params: Vec<&FieldInfo> = info.fields.iter().filter(|field| v2_param(field)).collect();
    for _ in &params {
        kinds.push(aim::LifecycleKind::InitParam);
    }
    // `resetStateVarsOnReuse` is written for every V2 struct, right after the constructor, before
    // the member declarations (`process_struct_componentV2.rs:72`).
    kinds.push(aim::LifecycleKind::ResetStateVarsOnReuse);
    // Its body: the per-member resets in source order (`:134-152`), then the monitor reset.
    let mut resets: Vec<(usize, aim::LifecycleKind)> = Vec::new();
    for field in &info.fields {
        if let Some(kind) = v2_reset_kind(field) {
            resets.push((field.offset, kind));
        }
    }
    for name in &info.computed {
        // A getter the method list already knows keeps its place; one that cannot be located
        // falls back to the end of the body, ahead of the monitor reset (`:140-148`).
        let offset = computed_getter_offset(info, name).unwrap_or(usize::MAX);
        resets.push((offset, aim::LifecycleKind::ResetComputed));
    }
    // `sort_by_key` is stable, as the emitter's is: members at one offset keep the order they
    // were pushed in.
    resets.sort_by_key(|(offset, _)| *offset);
    kinds.extend(resets.into_iter().map(|(_, kind)| kind));
    // `createResetStateVarsOnReuse` appends the monitor reset itself, after the body it was
    // handed (`:153-155`).
    if info.has_monitor {
        kinds.push(aim::LifecycleKind::ResetMonitorsOnReuse);
    }
    // `emit_v2_update_state_vars` returns without writing anything unless the struct declares a
    // `@Param`, and the method lands after the members (`process_struct_componentV2.rs:353-367`).
    if !params.is_empty() {
        kinds.push(aim::LifecycleKind::UpdateStateVars);
    }
    kinds
}

/// Whether `emit_v2_field_init` turns this member into an `initParam` call
/// (`process_struct_componentV2.rs:85-107`): `static` and `@Env` are skipped before any branch,
/// `@BuilderParam` takes the parent's value by assignment, `@Param` is the `initParam` branch.
fn v2_param(field: &FieldInfo) -> bool {
    !field.is_static && !field.has("Env") && !field.has("BuilderParam") && field.has("Param")
}

/// Which reuse reset this member contributes, if any (`process_struct_componentV2.rs:165-207`).
///
/// The branches are checked in the emitter's order: `static` / `@Env` are excluded, then
/// `@BuilderParam` and `@Event` and every other decorator write a plain assignment (re-read the
/// parent's value / reset to the declared default), which is a statement of
/// `resetStateVarsOnReuse` and not a lifecycle member of its own. Only `@Param` (`resetParam`)
/// and `@Consumer` (`resetConsumer`) are reset *calls*.
fn v2_reset_kind(field: &FieldInfo) -> Option<aim::LifecycleKind> {
    if field.is_static || field.has("Env") {
        return None;
    }
    if field.has("BuilderParam") {
        return None;
    }
    if field.has("Param") {
        return Some(aim::LifecycleKind::ResetParam);
    }
    if field.has("Event") {
        return None;
    }
    if field.has("Consumer") {
        return Some(aim::LifecycleKind::ResetConsumer);
    }
    None
}

/// Where the `@Computed` getter for `name` stands in the source.
///
/// The rule is `process_struct_componentV2.rs::computed_getter_offset`'s (private there): a
/// member of `methods` whose first tokens, past decorators and modifiers, are `get <name> (`. The
/// two orderings have to agree, or a struct that declares a getter between two fields would be
/// modelled in one order and emitted in the other; the fixtures with a `@Computed` beside a
/// `@Param` keep the pair in step.
fn computed_getter_offset(info: &ComponentInfo, name: &str) -> Option<usize> {
    for (index, text) in info.methods.iter().enumerate() {
        if !is_getter_for(text, name) {
            continue;
        }
        if let Some(offset) = info.method_offsets.get(index) {
            return Some(*offset);
        }
    }
    None
}

/// Whether this method text declares `get <name>(`, past any decorators and modifiers.
fn is_getter_for(text: &str, name: &str) -> bool {
    let tokens = crate::build::lex::tokenize(text);
    let mut index = 0usize;
    while index + 2 < tokens.len() {
        let token = &tokens[index];
        if token.is_punct('@') {
            index += 2;
            continue;
        }
        if token.kind == crate::build::lex::Kind::Ident
            && matches!(
                token.text,
                "private" | "public" | "protected" | "static" | "async"
            )
        {
            index += 1;
            continue;
        }
        break;
    }
    let is_get = tokens
        .get(index)
        .is_some_and(|t| t.kind == crate::build::lex::Kind::Ident && t.text == "get");
    let is_name = tokens
        .get(index + 1)
        .is_some_and(|t| t.kind == crate::build::lex::Kind::Ident && t.text == name);
    let opens = tokens.get(index + 2).is_some_and(|t| t.is_punct('('));
    is_get && is_name && opens
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aim::node as aim;
    use crate::build::stage::utils::{protocol_for, V1_PROTOCOL};

    /// No project context: the `@kit.*` and cross-file builder passes are the only readers of
    /// these two tables, and the fixtures here use neither.
    const OPTS: crate::build::lower::ets_transpile::TranspileOptions<'static> =
        crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };

    /// The name of a kind, so an expectation is readable in a failure message.
    fn name_of(kind: &aim::LifecycleKind) -> &'static str {
        match kind {
            aim::LifecycleKind::SetInitiallyProvidedValue => "setInitiallyProvidedValue",
            aim::LifecycleKind::UpdateStateVars => "updateStateVars",
            aim::LifecycleKind::PurgeVariableDependenciesOnElmtId => {
                "purgeVariableDependenciesOnElmtId"
            }
            aim::LifecycleKind::AboutToBeDeleted => "aboutToBeDeleted",
            aim::LifecycleKind::UpdateRecycleElmtId => "updateRecycleElmtId",
            aim::LifecycleKind::ResetStateVarsOnReuse => "resetStateVarsOnReuse",
            aim::LifecycleKind::InitParam => "initParam",
            aim::LifecycleKind::ResetParam => "resetParam",
            aim::LifecycleKind::ResetConsumer => "resetConsumer",
            aim::LifecycleKind::ResetComputed => "resetComputed",
            aim::LifecycleKind::ResetMonitorsOnReuse => "resetMonitorsOnReuse",
        }
    }

    /// What the pass produces for the first component of `source`.
    fn members(source: &str) -> Vec<&'static str> {
        let file = crate::build::lower::ets_component::read_component_file(source, &[])
            .expect("the fixture parses")
            .0;
        let info = &file.components[0];
        let protocol = if protocol_for(info, V1_PROTOCOL).v2 {
            aim::ComponentProtocol::V2
        } else {
            aim::ComponentProtocol::V1
        };
        lifecycle_of(info, protocol, source)
            .iter()
            .map(|member| name_of(&member.kind))
            .collect()
    }

    /// The members are synthesized, so their span is the one `component_of` gives the node: the
    /// declaration, decorators included. A later pass that has to place an emitted member keeps
    /// pointing at the struct the reference hangs it on.
    #[test]
    fn every_member_stands_where_its_struct_does() {
        let source = "\
@Entry
@Component
struct Badge {
  @State count: number = 0;
  build() {
    Text(`${this.count}`)
  }
}
";
        let file = crate::build::lower::ets_component::read_component_file(source, &[])
            .expect("the fixture parses")
            .0;
        let info = &file.components[0];
        let component = crate::build::lower::ets2aim::lower_components(source)
            .expect("lower")
            .remove(0);
        let members = lifecycle_of(info, aim::ComponentProtocol::V1, source);
        assert_eq!(members.len(), 4);
        for member in &members {
            assert_eq!(member.span, component.span, "the struct's own span");
            assert!(
                member.body.is_none(),
                "the statements belong to another pass"
            );
        }
    }
}
