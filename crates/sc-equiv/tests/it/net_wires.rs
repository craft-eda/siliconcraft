//! The netlist run with wires: the recorded gold `wires_pads` (a pad ring, see
//! `sc-equiv-rtl/tests/rtl/wires_pads.sv`) against hand-written netlists of cells with an `inout`
//! pin. The structural check of the wires is the checker's own code; certifaiger sees the AIGER
//! certificate of the logic only, which has no wires. The agreement shown here is that both
//! checks see the same cut: with one pad pin swapped the logic check still proves every
//! output (a wire is no logic) and the wire check alone makes the verdict `different`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use crate::common::{checker, netlist_job};
use sc_equiv::codes::EQV0005;
use sc_equiv::model::codes::EQV0350;
use sc_equiv::run::{Report, run_netlist};
use sc_equiv::testing::FakeMeter;
use sc_equiv::verdict::{BitStatus, RunStatus};

const LIB: &str = "library (padlib) {
  cell (PADC) { area : 1; pin (I) { direction : input; } pin (PAD) { direction : inout; } }
  cell (DRVC) { area : 1; pin (O) { direction : output; } }
  cell (ANT) { area : 1; pin (D) { direction : input; } }
  cell (LOADC) { area : 1; pin (A) { direction : input; } pin (Y) { direction : output; } }
}
";

const PADS: &str = "module wires_pads_ring (i, y, a);
  input i;
  output [1:0] y;
  inout [1:0] a;
  PADC pad0 (.PAD(a[0]), .I(i));
  PADC pad1 (.PAD(a[1]), .I(i));
  DRVC drv (.O(a[0]));
  LOADC ld0 (.A(a[0]), .Y(y[0]));
  LOADC ld1 (.A(a[1]), .Y(y[1]));
endmodule
module wires_pads (i, y, p, spare);
  input i;
  output [1:0] y;
  inout [1:0] p;
  inout spare;
  wires_pads_ring r (.i(i), .y(y), .a(p));
endmodule
";

fn run(text: &str) -> Report {
    let d = tempfile::tempdir().unwrap();
    let lib = d.path().join("pads.lib");
    std::fs::write(&lib, LIB).unwrap();
    let mut j = netlist_job(d.path(), "wires_pads", text);
    j.liberty = vec![lib];
    let rn = checker();
    run_netlist(&j, &rn, &FakeMeter::open())
}

fn count(r: &Report, name: &str) -> u64 {
    r.stats
        .counts
        .iter()
        .find(|(n, _)| n == name)
        .unwrap_or_else(|| panic!("no count {name}: {:?}", r.stats.counts))
        .1
}

#[test]
fn a_correct_pad_ring_is_equivalent_and_counts_its_wires() {
    let r = run(PADS);
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    // Two bits of `p` and `spare`: three wires; bit 0 has the port, the pin, the driver and the
    // load, bit 1 the port, the pin and the load, `spare` the port.
    assert_eq!(count(&r, "wires"), 3);
    assert_eq!(count(&r, "wire-leaves"), 4 + 3 + 1);
}

#[test]
fn a_diode_on_a_pad_wire_is_left_out_and_hides_no_other_load() {
    let diode = PADS.replace("  DRVC drv", "  ANT an0 (.D(a[0]));\n  DRVC drv");
    let r = run(&diode);
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
    let cells = &r.verdict.held().cells;
    assert_eq!(
        (cells.len(), &*cells[0].cell, cells[0].count),
        (1, "ANT", 1)
    );
    assert_eq!(count(&r, "wire-leaves"), 4 + 3 + 1);
    // The load of `ld0` moves to the other wire next to the diode.
    let r = run(&diode.replace("LOADC ld0 (.A(a[0])", "LOADC ld0 (.A(a[1])"));
    assert_eq!(r.verdict.status(), RunStatus::Different);
    assert!(r.diagnostics.iter().any(|d| *d.code() == EQV0350));
}

#[test]
fn a_swapped_pad_pin_is_different_by_the_wire_check_alone() {
    let swapped = PADS
        .replace("PADC pad0 (.PAD(a[0])", "PADC pad0 (.PAD(a[X])")
        .replace("PADC pad1 (.PAD(a[1])", "PADC pad1 (.PAD(a[0])")
        .replace("a[X]", "a[1]");
    let r = run(&swapped);
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    let d = r
        .diagnostics
        .iter()
        .find(|d| *d.code() == EQV0350)
        .expect("EQV0350");
    assert!(
        d.message.contains("r/pad0.PAD[0] (inout pin)")
            && d.message.contains("r/pad1.PAD[0] (inout pin)"),
        "{}",
        d.message
    );
    // The logic check proved every output: the wires are no logic, and it is the same cut.
    let wires: Vec<_> = r
        .verdict
        .bits()
        .iter()
        .filter(|b| b.port == "wires")
        .collect();
    assert_eq!(wires.len(), 1);
    assert_eq!(wires[0].status, BitStatus::Different);
    for b in r.verdict.bits().iter().filter(|b| b.port != "wires") {
        assert_eq!(b.status, BitStatus::Proved, "{}", b.port);
    }
}

#[test]
fn a_moved_load_and_a_missing_driver_are_different() {
    // `ld0` reads bit 1 instead of bit 0.
    let moved = PADS.replace("LOADC ld0 (.A(a[0])", "LOADC ld0 (.A(a[1])");
    let r = run(&moved);
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    let d = r.diagnostics.iter().find(|d| *d.code() == EQV0350).unwrap();
    assert!(d.message.contains("r/ld0.A[0] (load)"), "{}", d.message);
    // The driver left out.
    let r = run(&PADS.replace("  DRVC drv (.O(a[0]));\n", ""));
    assert_eq!(
        r.verdict.status(),
        RunStatus::Different,
        "{:?}",
        r.diagnostics
    );
    let d = r.diagnostics.iter().find(|d| *d.code() == EQV0350).unwrap();
    assert!(d.message.contains("r/drv.O[0] (driver)"), "{}", d.message);
}

#[test]
fn a_load_with_logic_on_the_wire_is_refused() {
    let r = run(&PADS.replace("  DRVC drv (.O(a[0]));\n", "  assign a[0] = i;\n"));
    assert!(
        r.diagnostics.iter().any(|d| d.code().as_str() == "EQV0416"),
        "{:?}",
        r.diagnostics
            .iter()
            .map(|d| d.code().as_str())
            .collect::<Vec<_>>()
    );
    assert!(r.diagnostics.iter().any(|d| *d.code() == EQV0005));
}

/// The netlist of `wires_pads` after a flat synthesis: one module whose cells carry the path
/// of the instance they came from, joined with `/` (an escaped identifier), as
/// `io.write_verilog` writes a flat design.
const PADS_FLAT: &str = "module wires_pads (i, y, p, spare);
  input i;
  output [1:0] y;
  inout [1:0] p;
  inout spare;
  PADC \\r/pad0 (.PAD(p[0]), .I(i));
  PADC \\r/pad1 (.PAD(p[1]), .I(i));
  DRVC \\r/drv (.O(p[0]));
  LOADC \\r/ld0 (.A(p[0]), .Y(y[0]));
  LOADC \\r/ld1 (.A(p[1]), .Y(y[1]));
endmodule
";

#[test]
fn flat_cell_names_pair_with_the_instance_path_of_gold() {
    let r = run(PADS_FLAT);
    assert_eq!(
        r.verdict.status(),
        RunStatus::Equivalent,
        "{:?}",
        r.diagnostics
    );
}
