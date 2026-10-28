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

/// The directory of the efabless sky130 SRAM macros (`nix/sky130-sram.nix`): `<macro>.lef`
/// and `<macro>_TT_1p8V_25C.lib` for each of the three macros.
///
/// Panics when `SC_SKY130_SRAM` is not set.
#[must_use]
pub fn sky130_sram() -> PathBuf {
    match std::env::var_os("SC_SKY130_SRAM") {
        Some(p) => PathBuf::from(p),
        None => panic!("SC_SKY130_SRAM is not set; run inside nix develop"),
    }
}

/// The names of the three efabless SRAM macros of [`sky130_sram`].
pub const SKY130_SRAM_MACROS: [&str; 3] = [
    "sky130_sram_1kbyte_1rw1r_32x256_8",
    "sky130_sram_1kbyte_1rw1r_8x1024_8",
    "sky130_sram_2kbyte_1rw1r_32x512_8",
];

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

/// A flat netlist of 20 sky130 high-density cells: a vector input and output and a tie cell.
/// It is the netlist of [`SKY130_FLAT_DEF`].
pub const SKY130_FLAT_V: &str = include_str!("../testdata/verilog/sky130_flat.v");

/// The placement of [`SKY130_FLAT_V`]: four rows, 20 components, 10 I/O pins, 26 nets and
/// tracks on `met1` and `met2`.
pub const SKY130_FLAT_DEF: &str = include_str!("../testdata/def/sky130_flat.def");
