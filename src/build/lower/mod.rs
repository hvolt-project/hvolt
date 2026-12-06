//! lower
pub(crate) mod aim_stage;
pub(crate) mod enum_init;
// The Ets front end produces `aim::Component` nodes, and nothing consumes them yet: `aim2abc`
// prints a file's statements, not a component skeleton. The pass is complete and tested
// (`cargo test --lib ets2aim`), so the dead-code allowance is about the missing consumer
// rather than about unfinished code -- remove it the moment a consumer lands.
#[allow(dead_code)]
pub(crate) mod ets2aim;
pub(crate) mod ets_component;
pub(crate) mod ets_js_emit;
pub(crate) mod ets_output;
pub(crate) mod ets_plain;
pub(crate) mod ets_transpile;
pub(crate) mod program_emit;
pub(crate) mod staged_text;
pub(crate) mod ui_syntax;
