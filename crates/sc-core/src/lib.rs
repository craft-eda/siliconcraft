//! Core types shared by all crates: typed IDs, integer geometry, physical units and
//! interned names.
//!
//! This crate has no runtime dependencies. The `serde` and `schemars` features add
//! `Serialize`, `Deserialize` and `JsonSchema` impls.

pub mod geom;
pub mod id;
pub mod names;
pub mod units;
