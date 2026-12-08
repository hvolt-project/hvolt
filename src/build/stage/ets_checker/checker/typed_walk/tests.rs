//! The C10 walk gate is removed with the oxc front end (task-283).
//!
//! It ran the typed type-rule runner and the oxc `Visit` walk over one checker construction
//! and compared diagnostics per code. Both halves of the comparison are gone (the oxc walker
//! and the per-arm checker construction); the typed runner is covered by the typed-only
//! checker gates rebuilt in the checker batch.
