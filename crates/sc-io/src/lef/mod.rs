//! The LEF reader: a statement scanner, a model, a typed reader and a construct table.

pub mod constructs;
pub mod model;
pub mod read;
pub mod scan;

pub use crate::codes::{
    LEF0001, LEF0002, LEF0003, LEF0004, LEF0005, LEF0006, LEF0007, LEF0008, LEF0009, LEF0010,
    LEF0011, LEF0012, LEF0013,
};
pub use constructs::CONSTRUCTS;
pub use model::{
    ABSTRACT_PROPERTY, DEFAULT_BUSBITCHARS, DEFAULT_DIVIDERCHAR, Layer, Lef, Macro, NonDefault,
    Pin, PolygonShape, Shape, Site, Stmts, Via, ViaGen, ViaLayer, ViaRule, ViaRuleLayer,
};
pub use read::read;

/// The inventory of the LEF references: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../../data/lef-inventory.tsv");

/// The versions that inventory entries may cite in their version column: the Language Reference
/// that has the construct. A file may declare `VERSION` 5.7, 5.8 or 6.0 (`Version`); 5.7 is
/// read with the 5.8 rules without the 5.8 additions, so no entry cites it.
pub const VERSIONS: &[&str] = &["5.8", "6.0"];
