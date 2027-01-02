//! The output of `recover_buffers` is the same at any thread count: a design of many buffers,
//! some that go together, some whose removal breaks a design rule and some in series, is
//! recovered at one and at eight threads and prints the same netlist and notes.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::fmt::Write as _;
use std::path::Path;

use crate::netlist_host::print_at;

/// The large inverters behind the buffer of group `k`: with six of them the weak inverter in
/// front is over its capacitance limit at the margin of 50 percent once the buffer is gone.
fn loads_of(k: usize) -> usize {
    [1, 2, 3, 6][k % 4]
}

/// `n` groups: a weak inverter `i<k>` from the input port `a<k>`, the buffer `b<k>` and the
/// large inverters `l<k>_<j>` behind it, each to its own output port. Every fifth group has a
/// second buffer `c<k>` in series behind the first.
fn groups_sn(n: usize) -> String {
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
    let outs = |k: usize| (0..loads_of(k)).map(move |j| format!("z{k}_{j}"));
    for k in 0..n {
        let _ = writeln!(
            s,
            "sdc set_input_transition 0.02 [get_ports a{k}]\n\
             sdc set_input_delay 0.1 -clock clk [get_ports a{k}]\n\
             sdc set_output_delay 0.1 -clock clk [get_ports {{{}}}]",
            outs(k).collect::<Vec<_>>().join(" "),
        );
    }
    let rows = i32::try_from(n).unwrap();
    let _ = writeln!(s, "die 0 0 100000 {}", rows * 60_000 + 20_000);
    let _ = writeln!(s, "pin clk 0 0");
    for k in 0..n {
        let y = i32::try_from(k).unwrap() * 60_000 + 10_000;
        let _ = writeln!(
            s,
            "pin a{k} 0 {y}\nplace i{k} 20000 {y}\nplace b{k} 30000 {y}"
        );
        if k % 5 == 0 {
            let _ = writeln!(s, "place c{k} 35000 {y}");
        }
        for (j, z) in outs(k).enumerate() {
            let yj = y + i32::try_from(j).unwrap() * 8_000;
            let _ = writeln!(s, "pin {z} 100000 {yj}\nplace l{k}_{j} 45000 {yj}");
        }
    }
    let ins = (0..n)
        .map(|k| format!("a{k}"))
        .collect::<Vec<_>>()
        .join(", ");
    let all_outs = (0..n).flat_map(outs).collect::<Vec<_>>().join(", ");
    let _ = writeln!(s, "module top (clk, {ins}, {all_outs});");
    let _ = writeln!(s, "  input clk, {ins};");
    let _ = writeln!(s, "  output {all_outs};");
    for k in 0..n {
        let _ = writeln!(s, "  wire n{k};\n  wire m{k};");
        if k % 5 == 0 {
            let _ = writeln!(s, "  wire h{k};");
        }
    }
    for k in 0..n {
        let _ = writeln!(s, "  sky130_fd_sc_hd__inv_1 i{k} (.A(a{k}), .Y(n{k}));");
        // The large inverters read the net `m<k>`: that of the second buffer where there is one.
        if k % 5 == 0 {
            let _ = writeln!(
                s,
                "  sky130_fd_sc_hd__buf_8 b{k} (.A(n{k}), .X(h{k}));\n  \
                 sky130_fd_sc_hd__buf_8 c{k} (.A(h{k}), .X(m{k}));"
            );
        } else {
            let _ = writeln!(s, "  sky130_fd_sc_hd__buf_8 b{k} (.A(n{k}), .X(m{k}));");
        }
        for (j, z) in outs(k).enumerate() {
            let _ = writeln!(s, "  sky130_fd_sc_hd__inv_8 l{k}_{j} (.A(m{k}), .Y({z}));");
        }
    }
    s.push_str("endmodule\n");
    s
}

#[test]
fn many_buffers_are_recovered_the_same_at_one_and_eight_threads() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/recover_buffers");
    let input = groups_sn(40);
    let run = "netlist(recover_buffers{cap_margin=50.0})";
    let one = print_at(&format!("{run} threads=1"), &input, "groups.sn", &dir);
    let eight = print_at(&format!("{run} threads=8"), &input, "groups.sn", &dir);
    assert!(!one.starts_with("error"), "{one}");
    // Buffers went and buffers stayed after a part was taken back, so the runs have something
    // to differ in: the group 1 has two loads and loses its buffer, the group 3 has six and
    // keeps it.
    assert!(
        one.contains("// diag OPT0308: the buffer recovery took "),
        "{one}"
    );
    assert!(
        one.contains("// diag OPT0309: pass 1 of the buffer recovery: "),
        "{one}"
    );
    assert!(!one.contains("sky130_fd_sc_hd__buf_8 b1 ("), "{one}");
    assert!(one.contains("sky130_fd_sc_hd__buf_8 b3 ("), "{one}");
    assert_eq!(one, eight);
}
