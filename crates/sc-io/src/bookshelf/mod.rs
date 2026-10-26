//! The Bookshelf reader: a construct table checked against an inventory of the Limbo grammar.

pub mod constructs;

pub use constructs::CONSTRUCTS;

/// The inventory of the Bookshelf grammar: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../../data/bookshelf-inventory.tsv");

/// The versions of the benchmark formats that inventory entries cite.
pub const VERSIONS: &[&str] = &["ISPD2005", "ISPD2006", "ISPD2011", "DAC2012"];
