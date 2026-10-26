//! Paths to external test data.

use std::path::PathBuf;

/// The directory of the fetched sky130 high-density files (`SC_SKY130_HD`).
///
/// # Panics
///
/// Panics when `SC_SKY130_HD` is not set.
#[must_use]
pub fn sky130_hd() -> PathBuf {
    match std::env::var_os("SC_SKY130_HD") {
        Some(p) => PathBuf::from(p),
        None => panic!("SC_SKY130_HD is not set; run inside nix develop"),
    }
}

/// A small netlist of sky130 high-density cells: two modules, vector ports, constant ties and
/// escaped names.
pub const SKY130_SMALL_V: &str = include_str!("../testdata/verilog/sky130_small.v");

/// The directory of the tiny Bookshelf design (`tiny.aux`, `.nodes`, `.nets`, `.wts`, `.pl`,
/// `.scl`): 10 nodes, 2 of them terminals, 8 nets, 5 rows.
#[must_use]
pub fn bookshelf_tiny() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/bookshelf/tiny")
}

/// A small placed design of sky130 high-density cells: four rows, 20 components, 7 I/O pins,
/// 20 nets, tracks on `met1` and `met2`, a blockage, a region and a group.
pub const SKY130_SMALL_DEF: &str = include_str!("../testdata/def/sky130_small.def");
