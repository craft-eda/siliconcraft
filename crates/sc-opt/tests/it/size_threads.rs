//! The output of `size_setup` is the same at any thread count: a design of many drivers, each
//! with its own load and its own required time, is sized at one and at eight threads and prints
//! the same netlist and notes.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::fmt::Write as _;
use std::path::Path;

use crate::netlist_host::print_at;

/// `n` drivers `d<k>` of the smallest buffer, each from its own input port to its own output
/// port. The loads and the output delays differ from driver to driver, so some endpoints fail
/// by a little and some by much, and two of three drivers have a larger size that gains.
fn drivers_sn(n: usize) -> String {
    let mut s = String::from(
        "sc.netlist 1
liberty ../../libs/sky130.lib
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
wire_rc 0.001 1.0
sdc create_clock -name clk -period 10 [get_ports clk]
",
    );
    for k in 0..n {
        let _ = writeln!(
            s,
            "sdc set_input_transition 0.02 [get_ports a{k}]\n\
             sdc set_input_delay 0.1 -clock clk [get_ports a{k}]\n\
             sdc set_output_delay {} -clock clk [get_ports z{k}]\n\
             sdc set_load {} [get_ports z{k}]",
            // Every third driver has a required time it meets.
            if k % 3 == 0 { "0.1" } else { "9.9" },
            // The loads go from one every size carries to one the smaller sizes do not.
            ["0.02", "0.1", "0.2", "0.4"][k % 4],
        );
    }
    let rows = i32::try_from(n).unwrap();
    let _ = writeln!(s, "die 0 0 100000 {}", rows * 10_000 + 20_000);
    let _ = writeln!(s, "pin clk 0 0");
    for k in 0..rows {
        let y = k * 10_000 + 10_000;
        let _ = writeln!(
            s,
            "pin a{k} 0 {y}\npin z{k} 100000 {y}\nplace d{k} 50000 {y}"
        );
    }
    let list = |p: &str| {
        (0..n)
            .map(|k| format!("{p}{k}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(s, "module top (clk, {}, {});", list("a"), list("z"));
    let _ = writeln!(s, "  input clk, {};", list("a"));
    let _ = writeln!(s, "  output {};", list("z"));
    for k in 0..n {
        let _ = writeln!(s, "  sky130_fd_sc_hd__buf_1 d{k} (.A(a{k}), .X(z{k}));");
    }
    s.push_str("endmodule\n");
    s
}

#[test]
fn many_cells_are_sized_the_same_at_one_and_eight_threads() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/size_setup");
    let input = drivers_sn(48);
    let run = "netlist(size_setup)";
    let one = print_at(&format!("{run} threads=1"), &input, "drivers.sn", &dir);
    let eight = print_at(&format!("{run} threads=8"), &input, "drivers.sn", &dir);
    assert!(!one.starts_with("error"), "{one}");
    // Cells went up and a cell whose endpoint is met kept its size, so the runs have
    // something to differ in.
    assert!(
        one.contains("// diag OPT0248: the setup sizing kept "),
        "{one}"
    );
    assert!(!one.contains("the setup sizing kept 0 resizes"), "{one}");
    assert!(one.contains("sky130_fd_sc_hd__buf_1 d0 ("), "{one}");
    assert!(!one.contains("sky130_fd_sc_hd__buf_1 d2 ("), "{one}");
    assert_eq!(one, eight);
}
