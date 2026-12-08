//! ArkTS UI syntax routing: `route::detect` names the component protocol a source declares
//! (`@Component` -> V1, `@ComponentV2` -> V2, neither -> plain).
//!
//! R7C: the text transform routes (`v1`/`v2` -> `expand_component_file*`) are retired; the
//! component path constructs AIM directly (`ets_component::aim_expand`), the plain path
//! lowers through `ets_plain`. Only the route decision remains here.

pub(crate) mod route;
