//! The output of `restructure_timing` is the same at any thread count: a design of many cones,
//! each a region of its own, is restructured at one and at eight threads and prints the same
//! netlist, placement and notes.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::fmt::Write as _;
use std::path::Path;

use crate::netlist_host::print_at;

/// `cones` copies of the cone of the case `a_critical_cone_is_covered_again_and_its_cells_are_placed`:
/// two AND gates next to the output, with the driver `d<k>` of an input of the first far away,
/// one row of the die per cone.
fn cones_sn(cones: usize) -> String {
    let mut s = String::from(
        "sc.netlist 1
liberty ../../../../sc-cmd-timing/tests/libs/timing.lib
tech_lef ../../../../sc-cmd-timing/tests/libs/timing.tlef
cell_lef ../../libs/sky130_fd_sc_hd__buf_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__buf_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__buf_4.lef
cell_lef ../../libs/sky130_fd_sc_hd__inv_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__inv_2.lef
cell_lef ../../libs/sky130_fd_sc_hd__nand2_1.lef
cell_lef ../../../../sc-cmd-timing/tests/libs/sky130_fd_sc_hd__and2_1.lef
cell_lef ../../libs/sky130_fd_sc_hd__dfxtp_1.lef
wire_rc 0.02 0.05
sdc create_clock -name clk -period 0.2
",
    );
    let list = |p: &str| {
        (0..cones)
            .map(|k| format!("{p}{k}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let _ = writeln!(
        s,
        "sdc set_input_delay 0 -clock clk [get_ports {{{} {} {}}}]",
        list("a"),
        list("b"),
        list("c")
    );
    let _ = writeln!(
        s,
        "sdc set_output_delay 0 -clock clk [get_ports {{{}}}]",
        list("y")
    );
    let n = i32::try_from(cones).unwrap();
    let _ = writeln!(s, "die 0 0 600000 {}", n * 100_000);
    for k in 0..n {
        let y = k * 100_000;
        let _ = writeln!(s, "pin a{k} 0 {}", y + 50_000);
        let _ = writeln!(s, "pin b{k} 560000 {}", y + 20_000);
        let _ = writeln!(s, "pin c{k} 580000 {}", y + 80_000);
        let _ = writeln!(s, "pin y{k} 600000 {}", y + 50_000);
    }
    for k in 0..n {
        let y = k * 100_000;
        let _ = writeln!(s, "place d{k} 5000 {}", y + 50_000);
        let _ = writeln!(s, "place g{} 570000 {}", 2 * k, y + 30_000);
        let _ = writeln!(s, "place g{} 590000 {}", 2 * k + 1, y + 50_000);
    }
    let ports = ["a", "b", "c", "y"].map(list).join(" ").replace(' ', ", ");
    let _ = writeln!(s, "module top ({ports});");
    let _ = writeln!(
        s,
        "  input {};",
        ["a", "b", "c"].map(list).join(" ").replace(' ', ", ")
    );
    let _ = writeln!(s, "  output {};", list("y").replace(' ', ", "));
    let _ = writeln!(s, "  wire {};", list("n").replace(' ', ", "));
    let _ = writeln!(s, "  wire {};", list("w").replace(' ', ", "));
    for k in 0..cones {
        let _ = writeln!(s, "  sky130_fd_sc_hd__buf_1 d{k} (.A(a{k}), .X(w{k}));");
        let _ = writeln!(
            s,
            "  sky130_fd_sc_hd__and2_1 g{} (.A(w{k}), .B(b{k}), .X(n{k}));",
            2 * k
        );
        let _ = writeln!(
            s,
            "  sky130_fd_sc_hd__and2_1 g{} (.A(n{k}), .B(c{k}), .X(y{k}));",
            2 * k + 1
        );
    }
    s.push_str("endmodule\n");
    s
}

#[test]
fn many_regions_are_restructured_the_same_at_one_and_eight_threads() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/restructure_timing");
    let input = cones_sn(24);
    let run = "netlist(restructure_timing{wire=\"steiner\",delay_calc=\"correlate\"})";
    let one = print_at(&format!("{run} threads=1"), &input, "cones.sn", &dir);
    let eight = print_at(&format!("{run} threads=8"), &input, "cones.sn", &dir);
    // The first round is kept (`OPT0168`) and every cone has new cells, so the runs have
    // something to differ in.
    assert!(one.contains("// diag OPT0168: round 1 "), "{one}");
    assert!(one.contains("; the round is kept"), "{one}");
    assert!(!one.starts_with("error"), "{one}");
    for k in 0..48 {
        assert!(
            !one.contains(&format!(" g{k} (")),
            "g{k} is still there:\n{one}"
        );
    }
    assert_eq!(one, eight);
}
