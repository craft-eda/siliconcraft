//! The two ways of a remap round give the same result at any thread count: a design of many
//! chains of selects, each a region the first round covers in an arrival-driven form, is
//! remapped at one and at eight threads and prints the same netlist and notes.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::fmt::Write as _;
use std::path::Path;

use crate::netlist_host::print_at;

/// The cells of one chain: `@k` is the number of the copy and `@g<j>` its gate `g<8k+j>`.
const CHAIN: &str = "  sky130_fd_sc_hd__buf_1 bs@k (.A(x@k), .X(s1_@k));
  sky130_fd_sc_hd__inv_1 iz@k (.A(s1_@k), .Y(z@k));
  sky130_fd_sc_hd__inv_1 ia@k (.A(s@k), .Y(ns0_@k));
  sky130_fd_sc_hd__inv_1 @g6 (.A(a@k), .Y(na@k));
  sky130_fd_sc_hd__inv_1 @g7 (.A(na@k), .Y(aa@k));
  sky130_fd_sc_hd__nand2_1 @g0 (.A(aa@k), .B(s@k), .Y(p0_@k));
  sky130_fd_sc_hd__nand2_1 @g1 (.A(d@k), .B(ns0_@k), .Y(q0_@k));
  sky130_fd_sc_hd__nand2_1 @g2 (.A(p0_@k), .B(q0_@k), .Y(m0_@k));
  sky130_fd_sc_hd__inv_1 ib@k (.A(s1_@k), .Y(ns1_@k));
  sky130_fd_sc_hd__nand2_1 @g3 (.A(m0_@k), .B(s1_@k), .Y(p1_@k));
  sky130_fd_sc_hd__nand2_1 @g4 (.A(e@k), .B(ns1_@k), .Y(q1_@k));
  sky130_fd_sc_hd__nand2_1 @g5 (.A(p1_@k), .B(q1_@k), .Y(y@k));
";

/// `chains` copies of the chain of selects of the case
/// `a_round_whose_forms_the_timer_rates_lower_is_kept_without_them`, each with its own ports.
/// The gates of copy `k` are `g<8k>` to `g<8k+7>`.
fn chains_sn(chains: usize) -> String {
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
wire_rc 0.001 0.1
sdc create_clock -name clk -period 0.9 [get_ports clk]
",
    );
    let list = |p: &str| {
        (0..chains)
            .map(|k| format!("{p}{k}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let _ = writeln!(
        s,
        "sdc set_input_delay 0.85 -clock clk [get_ports {{{}}}]",
        list("a")
    );
    let _ = writeln!(
        s,
        "sdc set_input_delay 0.70 -clock clk [get_ports {{{}}}]",
        list("x")
    );
    let _ = writeln!(
        s,
        "sdc set_input_delay 0 -clock clk [get_ports {{{} {} {}}}]",
        list("s"),
        list("d"),
        list("e")
    );
    let _ = writeln!(
        s,
        "sdc set_output_delay 0 -clock clk [get_ports {{{} {}}}]",
        list("y"),
        list("z")
    );
    let inputs = ["a", "s", "d", "x", "e"].map(list).join(" ");
    let outputs = ["y", "z"].map(list).join(" ");
    let _ = writeln!(
        s,
        "module top (clk, {}, {});",
        inputs.replace(' ', ", "),
        outputs.replace(' ', ", ")
    );
    let _ = writeln!(s, "  input clk, {};", inputs.replace(' ', ", "));
    let _ = writeln!(s, "  output {};", outputs.replace(' ', ", "));
    for w in [
        "s1_", "na", "aa", "ns0_", "ns1_", "p0_", "q0_", "m0_", "p1_", "q1_",
    ] {
        let _ = writeln!(s, "  wire {};", list(w).replace(' ', ", "));
    }
    for k in 0..chains {
        let mut cells = CHAIN.replace("@k", &k.to_string());
        for j in 0..8 {
            cells = cells.replace(&format!("@g{j} "), &format!("g{} ", 8 * k + j));
        }
        s.push_str(&cells);
    }
    s.push_str("endmodule\n");
    s
}

#[test]
fn a_round_run_both_ways_gives_the_same_result_at_one_and_eight_threads() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/remap_timing");
    let input = chains_sn(24);
    let one = print_at("netlist(remap_timing) threads=1", &input, "chains.sn", &dir);
    let eight = print_at("netlist(remap_timing) threads=8", &input, "chains.sn", &dir);
    assert!(!one.starts_with("error"), "{one}");
    // The first round takes a form in every chain, is run both ways and stays without the
    // forms; a later round is run both ways and stays with them, which makes it a third time.
    // So the runs have both outcomes of the comparison to differ in.
    assert!(
        one.contains(
            "// diag OPT0233: round 1 of the remap took an arrival-driven form in 24 regions"
        ),
        "{one}"
    );
    assert!(one.contains("; the round without the forms stays"), "{one}");
    assert!(one.contains("; the round with the forms stays"), "{one}");
    // The round that stays replaced the cells of every chain.
    for k in 0..24 {
        assert!(
            !one.contains(&format!(" g{} (", 8 * k + 6)),
            "the chain {k} has its cells:\n{one}"
        );
    }
    assert_eq!(one, eight);
}
