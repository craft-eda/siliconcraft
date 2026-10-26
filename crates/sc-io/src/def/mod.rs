//! The DEF reader: a construct table and an inventory of the published references.

pub mod constructs;

pub use constructs::{CONSTRUCTS, Version, introduced};

/// The inventory of the DEF references: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../../data/def-inventory.tsv");

/// The versions of the published reference that inventory entries cite.
pub const VERSIONS: &[&str] = &["5.7", "5.8", "6.0"];
