//! Core types shared by all crates: typed IDs, integer geometry, physical units and
//! interned names.
//!
//! The one runtime dependency is `blake3`, for `digest`. The `serde` and `schemars` features add
//! `Serialize`, `Deserialize` and `JsonSchema` impls; the `fuzzy` feature adds the one fuzzy
//! matcher of names (`fuzzy`).

pub mod copy_name;
pub mod digest;
pub mod dsu;
#[cfg(test)]
mod dsu_tests;
pub mod fit_name;
pub mod float;
#[cfg(feature = "fuzzy")]
pub mod fuzzy;
pub mod geom;
pub mod hier_name;
pub mod id;
pub mod mask;
pub mod names;
pub mod panic;
pub mod rc;
pub mod reg_name;
pub mod rng;
pub mod scc;
pub mod scope;
pub mod sorted;
pub mod topo;
pub mod tt;
pub mod units;
pub mod work;
