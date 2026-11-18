//! The Liberty reader: a statement scanner, a model, a typed reader and function expressions.

pub mod codes;
pub mod constructs;
pub mod expr;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod model;
pub mod read;
pub mod scan;

pub use codes::{
    CODES, LIB0001, LIB0002, LIB0003, LIB0004, LIB0005, LIB0006, LIB0007, LIB0008, LIB0009,
    LIB0010, LIB0011, LIB0012, LIB0013, LIB0014,
};
pub use constructs::CONSTRUCTS;
pub use model::{
    Bus, BusKind, BusType, Cell, CellAreaDef, InputVoltage, Library, OutputVoltage, PadSlots,
    PgPin, Pin, PinThresholds, Seq, SeqKind, Table, TableKind, Template, Thresholds, Timing,
    VoltageMap, WireLoad, WireLoadRange, WireLoadSelection,
};
pub use read::read;

/// The directory of the fetched sky130 high-density files (`SC_SKY130_HD`), for the tests.
#[cfg(test)]
pub(crate) fn sky130_hd() -> std::path::PathBuf {
    match std::env::var_os("SC_SKY130_HD") {
        Some(p) => p.into(),
        None => panic!("SC_SKY130_HD is not set; run inside nix develop"),
    }
}

/// The inventory of the Liberty references: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../data/liberty-inventory.tsv");

/// The versions of the published references that inventory entries cite: the suite R-2020.09
/// (Reference Manual and User Guide Volumes 1 and 2) and the three CCS characterization guides.
pub const VERSIONS: &[&str] = &["2020.09", "UG2-2007.03", "CCST-3.4", "CCSN-1.4", "CCSP-5.0"];
