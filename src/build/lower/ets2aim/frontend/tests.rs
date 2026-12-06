//! The dual-base lowering gate is removed with the oxc front end (task-283).
//!
//! Every test here compared the typed front end's lowering against the oxc one
//! (legacy::LowerCtx) on the same source and reported the differences. With the oxc front end
//! gone there is no second base to compare against; a typed-only replacement gate is rebuilt
//! in the typed-front-end batch, on the typed side alone.
