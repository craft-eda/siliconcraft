//! Core types shared by all crates: typed IDs, integer geometry, physical units and
//! interned names.
//!
//! This crate has no runtime dependencies. The `serde` and `schemars` features add
//! `Serialize`, `Deserialize` and `JsonSchema` impls; the `fuzzy` feature adds the one fuzzy
//! matcher of names (`fuzzy`).

pub mod fit_name;
#[cfg(feature = "fuzzy")]
pub mod fuzzy;
pub mod geom;
pub mod hier_name;
pub mod id;
pub mod names;
pub mod reg_name;
pub mod units;
