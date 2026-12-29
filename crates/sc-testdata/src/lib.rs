//! Paths to external test data and the fixtures of `crates/sc-io/testdata/`.

use std::path::PathBuf;

pub mod stage_nets;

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

/// The directory of the ASAP7 RVT TT kit (`nix/asap7.nix`): the five Liberty files, the 1x
/// tech LEF and the 1x cell LEF.
///
/// # Panics
///
/// Panics when `SC_ASAP7` is not set.
#[must_use]
pub fn asap7() -> PathBuf {
    match std::env::var_os("SC_ASAP7") {
        Some(p) => PathBuf::from(p),
        None => panic!("SC_ASAP7 is not set; run inside nix develop"),
    }
}

/// The directory of the ASAP7 TT current-source (CCS) Liberty files of the three Vt classes
/// (`nix/asap7-ccs.nix`, `SC_ASAP7_CCS`): 15 files, named like their `_nldm_` twins in
/// [`asap7`] with `_ccs_` in place of `_nldm_`. `None` when the variable is not set; the
/// caller states the reason it skips.
#[must_use]
pub fn asap7_ccs() -> Option<PathBuf> {
    std::env::var_os("SC_ASAP7_CCS").map(PathBuf::from)
}

/// The directory of the efabless sky130 SRAM macros (`nix/sky130-sram.nix`): `<macro>.lef`
/// and `<macro>_TT_1p8V_25C.lib` for each of the three macros.
///
/// # Panics
///
/// Panics when `SC_SKY130_SRAM` is not set.
#[must_use]
pub fn sky130_sram() -> PathBuf {
    match std::env::var_os("SC_SKY130_SRAM") {
        Some(p) => PathBuf::from(p),
        None => panic!("SC_SKY130_SRAM is not set; run inside nix develop"),
    }
}

/// The directory of the sky130 I/O cells (`nix/sky130-io.nix`): the `sky130_ef_io__*.lef` files
/// and the TT Liberty files that go with them.
///
/// # Panics
///
/// Panics when `SC_SKY130_IO` is not set.
#[must_use]
pub fn sky130_io() -> PathBuf {
    match std::env::var_os("SC_SKY130_IO") {
        Some(p) => PathBuf::from(p),
        None => panic!("SC_SKY130_IO is not set; run inside nix develop"),
    }
}

/// The directory of the `OpenROAD` pad test `skywater130_coyote_tc` (`nix/openroad-pad-test.nix`):
/// `coyote_tc.tcl`, the golden `coyote_tc.defok`, `coyote_tc.v`, `lef/*.lef`, `lib/*.lib` and
/// `sky130hs.tlef`.
///
/// # Panics
///
/// Panics when `SC_OPENROAD_PAD_TEST` is not set.
#[must_use]
pub fn openroad_pad_test() -> PathBuf {
    match std::env::var_os("SC_OPENROAD_PAD_TEST") {
        Some(p) => PathBuf::from(p),
        None => panic!("SC_OPENROAD_PAD_TEST is not set; run inside nix develop"),
    }
}

/// The directory of the IHP sg13g2 files (`nix/ihp-io.nix`), among them the technology LEF,
/// `sg13g2_io.lef`, `bondpad_70x70.lef`, the six `sg13g2_io_*.lib` files and the standard cells.
///
/// # Panics
///
/// Panics when `SC_IHP_IO` is not set.
#[must_use]
pub fn ihp_io() -> PathBuf {
    match std::env::var_os("SC_IHP_IO") {
        Some(p) => PathBuf::from(p),
        None => panic!("SC_IHP_IO is not set; run inside nix develop"),
    }
}

/// The directory of the `ICsprout55` kit (`nix/icsprout55.nix`, `SC_ICS55`): `tech/` (two
/// technology LEF files), `HVT/`, `SVT/` and `LVT/` (cell LEF, Verilog and the TT 1.20 V 25 C
/// Liberty file) and `io/` (I/O LEF, bond pad LEF and the TT I/O Liberty file). `None` when the
/// variable is not set; the caller states the reason it skips.
#[must_use]
pub fn ics55() -> Option<PathBuf> {
    std::env::var_os("SC_ICS55").map(PathBuf::from)
}

/// The directory of the three `ICsprout55` SRAM macros (`nix/icsprout55-sram.nix`,
/// `SC_ICS55_SRAM`): `<macro>.lef`, `<macro>_tt1p2v25cctyp.lib` and the Verilog files, for the
/// macros of [`ICS55_SRAM_MACROS`]. `None` when the variable is not set; the caller states the
/// reason it skips.
#[must_use]
pub fn ics55_sram() -> Option<PathBuf> {
    std::env::var_os("SC_ICS55_SRAM").map(PathBuf::from)
}

/// The names of the three `ICsprout55` SRAM macros of [`ics55_sram`].
pub const ICS55_SRAM_MACROS: [&str; 3] = [
    "ics55_ecos_sram_1024x32_m4_vt2",
    "ics55_ecos_sram_64x28_m8_vt5",
    "ics55_ecos_sram_256x8_m32",
];

/// The names of the three efabless SRAM macros of [`sky130_sram`].
pub const SKY130_SRAM_MACROS: [&str; 3] = [
    "sky130_sram_1kbyte_1rw1r_32x256_8",
    "sky130_sram_1kbyte_1rw1r_8x1024_8",
    "sky130_sram_2kbyte_1rw1r_32x512_8",
];

/// A small netlist of sky130 high-density cells: two modules, vector ports, constant ties and
/// escaped names.
pub const SKY130_SMALL_V: &str = include_str!("../../sc-io/testdata/verilog/sky130_small.v");

/// The directory of the tiny Bookshelf design (`tiny.aux`, `.nodes`, `.nets`, `.wts`, `.pl`,
/// `.scl`): 10 nodes, 2 of them terminals, 8 nets, 5 rows.
///
/// # Panics
///
/// Panics when `CARGO_MANIFEST_DIR` is not set.
#[must_use]
pub fn bookshelf_tiny() -> PathBuf {
    // Read at run time from the crate that runs the test (the crates are sibling folders): the
    // path compiled in would name the worktree whose build was cloned.
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR")
        .unwrap_or_else(|| panic!("CARGO_MANIFEST_DIR is not set: run the tests with cargo test"));
    PathBuf::from(manifest).join("../sc-io/testdata/bookshelf/tiny")
}

/// A small placed design of sky130 high-density cells: four rows, 20 components, 7 I/O pins,
/// 20 nets, tracks on `met1` and `met2`, a blockage, a region and a group.
pub const SKY130_SMALL_DEF: &str = include_str!("../../sc-io/testdata/def/sky130_small.def");

/// A flat netlist of 20 sky130 high-density cells: a vector input and output and a tie cell.
/// It is the netlist of [`SKY130_FLAT_DEF`].
pub const SKY130_FLAT_V: &str = include_str!("../../sc-io/testdata/verilog/sky130_flat.v");

/// The placement of [`SKY130_FLAT_V`]: four rows, 20 components, 10 I/O pins, 26 nets and
/// tracks on `met1` and `met2`.
pub const SKY130_FLAT_DEF: &str = include_str!("../../sc-io/testdata/def/sky130_flat.def");

/// The pins of an OpenROAD-flow-scripts DEF in their written form: `VDD` and `VSS` with three
/// `met5` shapes each in one `+ PORT`, two signal pins with one shape, two rows and two
/// components. A trimmed excerpt, copied unchanged otherwise, of `3_2_place_iop.odb` of the
/// design `serial_link` on the platform `sky130hd` of OpenROAD-flow-scripts, written by its
/// `write_def` command; the comment at the top of the file records the same.
pub const ORFS_PINS_DEF: &str = include_str!("../../sc-io/testdata/def/orfs_pins.def");

/// A small LEF 6.0 library of sky130-like layers and one cell that uses the 6.0 additions:
/// the `PORTOBS` and `SITE` property types, a site property, a layer manufacturing grid, shape
/// and via properties, the `REAL`, `ABSTRACT` and `NOROUTE` obstruction kinds, `OBSSPACING`
/// and `LEF_CDN_` properties.
pub const LEF60: &str = include_str!("../../sc-io/testdata/lef/lef60.lef");

/// A small SDC file covering clocks, delays, exceptions and design rules.
pub const EXAMPLE_SDC: &str = include_str!("../../sc-io/testdata/sdc/example.sdc");

/// A small DEF 6.0 design of sky130 high-density cells that uses the 6.0 additions: the new
/// property types and properties, absolute pin shapes, `PHYSICAL` and `PINPROPERTY`
/// components, blockage names and `ONLYPGNET`, route `WIDTH` and `SHIELD`, track `WIDTH`,
/// named ordered scan chains and a group with `POWERDOMAIN` and `COMPONENTS`.
pub const SKY130_60_DEF: &str = include_str!("../../sc-io/testdata/def/sky130_60.def");

/// The `SCANCHAINS` examples of the LEF/DEF 5.8 Language Reference in a DEF 5.8 file: six chains
/// with partitions, `MAXBITS`, common scan pins, floating and ordered lists, `BITS` and a start
/// on an I/O pin. The comment at the top of the file records the page of each example and what
/// was changed.
pub const SCANCHAINS_58_DEF: &str = include_str!("../../sc-io/testdata/def/scanchains_58.def");

/// The `KLayout` technology file of the OpenROAD-flow-scripts platform `sky130hd`, as it is.
pub const SKY130HD_LYT: &str = include_str!("../../sc-io/testdata/gds/sky130hd.lyt");

/// The `KLayout` technology file of the OpenROAD-flow-scripts platform `asap7`, as it is.
pub const ASAP7_LYT: &str = include_str!("../../sc-io/testdata/gds/asap7.lyt");

/// A two-domain sky130 high-density netlist: an always-on `top` and a switched block `u_sw` of
/// the module `sw_block`, with hand-placed isolation cells (`u_iso_y0`, `u_iso_y1`) and a level
/// shifter (`u_ls_y0`) on its outputs. The power intent is [`TWO_DOMAIN_TOP_UPF`].
pub const TWO_DOMAIN_TOP_V: &str = include_str!("../data/upf/two_domain/top.v");

/// The power intent of [`TWO_DOMAIN_TOP_V`]: the domains `PD_TOP` and `PD_SW`, a power switch, an
/// isolation strategy and a level shifter strategy that name the hand-placed cells, and the
/// power states of both domains.
pub const TWO_DOMAIN_TOP_UPF: &str = include_str!("../data/upf/two_domain/top.upf");
