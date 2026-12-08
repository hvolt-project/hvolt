//! The derived-tables dual-base gate is removed with the oxc front end (task-283).
//!
//! It read the same corpus through the syntax arm and through `DerivedTables::from_program`
//! (the oxc arm) and diffed the two tables. The oxc arm is gone; a typed-only gate that
//! checks the tables against the rules themselves is rebuilt in the checker batch.
