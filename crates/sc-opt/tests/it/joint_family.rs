//! `recover::family_members`, the members of a size family that the joint sizing chooses
//! from, on the library `tests/libs/sky130_families.lib`: the excerpt of the sky130 cells with
//! a buffer of another footprint (`sc_test_dly_1`) and a buffer with none (`sc_test_nofp_1`).
#![allow(clippy::unwrap_used, reason = "tests")]

use std::path::Path;

use craft_db::LibSet;
use sc_buffer::Sizes;
use sc_libbuild::netlist_text::NetlistText;
use sc_opt::engine::vt::VtMap;
use sc_opt::recover::family_members;

const SN: &str = "sc.netlist 1
liberty ../../libs/sky130_families.lib
tech_lef ../../libs/sky130.tlef
cell_lef ../../libs/sky130_fd_sc_hd__buf_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__buf_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__buf_4.lef
cell_lef ../../libs/sky130_fd_sc_hd__buf_8.lef
cell_lef ../../libs/sky130_fd_sc_hd__inv_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__inv_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__inv_4.lef
cell_lef ../../libs/sky130_fd_sc_hd__inv_8.lef
cell_lef ../../libs/sky130_fd_sc_hd__ebufn_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__ebufn_4.lef
cell_lef ../../libs/sky130_fd_sc_hd__nand2_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__nand2_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__nand2_4.lef
cell_lef ../../libs/sky130_fd_sc_hd__dfxtp_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__ha_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__ha_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__ha_4.lef
cell_lef ../../libs/sc_test_dly_1.lef
cell_lef ../../libs/sc_test_nofp_1.lef
module top (a, y);
  input a;
  output y;
  sky130_fd_sc_hd__buf_1 g (.A(a), .X(y));
endmodule
";

fn libs() -> std::sync::Arc<LibSet> {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/size_joint");
    let text = NetlistText::read(SN, "family.sn", &dir).unwrap();
    text.db().snapshot().design.libs.clone().unwrap()
}

/// The names of the members of the family of `cell`, with the cells `dont_use` holds for
/// left out of the sizes.
fn members(libs: &LibSet, cell: &str, dont_use: &[&str]) -> Vec<String> {
    let sizes = Sizes::new(libs, |n| dont_use.contains(&n));
    let vt = VtMap::new(libs, &[]);
    family_members(libs, &sizes, &vt, libs.cell(cell).unwrap())
        .into_iter()
        .map(|c| {
            libs.master(c)
                .name
                .trim_start_matches("sky130_fd_sc_hd__")
                .to_owned()
        })
        .collect()
}

#[test]
fn a_gate_has_every_drive_of_its_function_by_area_and_itself() {
    let libs = libs();
    for own in ["nand2_1", "nand2_2", "nand2_4"] {
        assert_eq!(
            members(&libs, &format!("sky130_fd_sc_hd__{own}"), &[]),
            ["nand2_1", "nand2_2", "nand2_4"],
            "{own}"
        );
    }
    assert_eq!(
        members(&libs, "sky130_fd_sc_hd__inv_2", &[]),
        ["inv_1", "inv_2", "inv_4", "inv_8"]
    );
}

#[test]
fn a_cell_that_may_not_be_used_is_no_member() {
    let libs = libs();
    assert_eq!(
        members(
            &libs,
            "sky130_fd_sc_hd__nand2_1",
            &["sky130_fd_sc_hd__nand2_4"]
        ),
        ["nand2_1", "nand2_2"]
    );
    // The cell itself is among its members only when it may be used.
    assert_eq!(
        members(
            &libs,
            "sky130_fd_sc_hd__nand2_2",
            &["sky130_fd_sc_hd__nand2_2"]
        ),
        ["nand2_1", "nand2_4"]
    );
}

#[test]
fn a_repeater_stays_in_its_footprint() {
    let libs = libs();
    // The buffer of another footprint and the buffer with none have the function of a buffer
    // and are in the size group; a buffer with a footprint takes neither.
    let all = members(&libs, "sc_test_nofp_1", &[]);
    assert!(all.contains(&"sc_test_dly_1".to_owned()), "{all:?}");
    assert!(all.contains(&"buf_4".to_owned()), "{all:?}");
    assert_eq!(
        members(&libs, "sky130_fd_sc_hd__buf_2", &[]),
        ["buf_1", "buf_2", "buf_4", "buf_8"]
    );
    assert_eq!(members(&libs, "sc_test_dly_1", &[]), ["sc_test_dly_1"]);
}
