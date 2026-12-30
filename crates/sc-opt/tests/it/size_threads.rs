//! The output of `size_setup`, of `size_band` and of `size_joint` is the same at any thread
//! count: a design of many drivers, each with its own load and its own required time, is sized
//! at one and at eight threads and prints the same netlist and notes.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::fmt::Write as _;
use std::path::Path;

use crate::netlist_host::{print_at, print_with};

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

/// `n` chains of two NAND gates of the smallest size, `p<k>` in front of `q<k>`, each from its
/// own input ports to its own output port. The loads differ from chain to chain, so the pairs
/// differ in what a larger driver, a larger sink and both together gain.
fn chains_sn(n: usize) -> String {
    let full = drivers_sn(0);
    let head = full.split("die ").next().unwrap();
    let mut s = String::from(head);
    for k in 0..n {
        let _ = writeln!(
            s,
            "sdc set_input_transition 0.02 [get_ports {{a{k} b{k} c{k}}}]\n\
             sdc set_input_delay 0.1 -clock clk [get_ports {{a{k} b{k} c{k}}}]\n\
             sdc set_output_delay 9.9 -clock clk [get_ports z{k}]\n\
             sdc set_load {} [get_ports z{k}]",
            ["0.005", "0.01", "0.05", "0.2"][k % 4],
        );
    }
    let rows = i32::try_from(n).unwrap();
    let _ = writeln!(s, "die 0 0 100000 {}", rows * 10_000 + 20_000);
    let _ = writeln!(s, "pin clk 0 0");
    for k in 0..rows {
        let y = k * 10_000 + 10_000;
        let _ = writeln!(
            s,
            "pin a{k} 0 {y}\npin b{k} 0 {}\npin c{k} 0 {}\npin z{k} 100000 {y}\n\
             place p{k} 30000 {y}\nplace q{k} 70000 {y}",
            y + 2_000,
            y + 4_000,
        );
    }
    let list = |p: &str| {
        (0..n)
            .map(|k| format!("{p}{k}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(
        s,
        "module top (clk, {}, {}, {}, {});",
        list("a"),
        list("b"),
        list("c"),
        list("z")
    );
    let _ = writeln!(
        s,
        "  input clk, {}, {}, {};",
        list("a"),
        list("b"),
        list("c")
    );
    let _ = writeln!(s, "  output {};", list("z"));
    let _ = writeln!(s, "  wire {};", list("w"));
    for k in 0..n {
        let _ = writeln!(
            s,
            "  sky130_fd_sc_hd__nand2_1 p{k} (.A(a{k}), .B(b{k}), .Y(w{k}));\n  \
             sky130_fd_sc_hd__nand2_1 q{k} (.A(w{k}), .B(c{k}), .Y(z{k}));"
        );
    }
    s.push_str("endmodule\n");
    s
}

#[test]
fn the_band_is_sized_the_same_at_one_and_eight_threads() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/size_band");
    let input = chains_sn(24);
    // A band as wide as the period holds every chain, so every pair makes its offers.
    let run = "netlist(size_band{band_pct=100,band_joint=true})";
    let one = print_at(&format!("{run} threads=1"), &input, "chains.sn", &dir);
    let eight = print_at(&format!("{run} threads=8"), &input, "chains.sn", &dir);
    assert!(!one.starts_with("error"), "{one}");
    assert!(
        one.contains("// diag OPT0271: the band sizing kept "),
        "{one}"
    );
    assert!(!one.contains("the band sizing kept 0 resizes"), "{one}");
    // Cells of both places of a chain went up, so the runs have something to differ in.
    assert!(!one.contains("sky130_fd_sc_hd__nand2_1 p3 ("), "{one}");
    assert!(!one.contains("sky130_fd_sc_hd__nand2_1 q3 ("), "{one}");
    assert_eq!(one, eight);
}

/// `n` copies of a driver `d<k>` whose net has the sink `c<k>` of a path that misses its
/// required time and three to six inverters `s<k>_<j>` with slack to spare, each copy with its
/// own ports. The side sinks differ in number from copy to copy.
fn splits_sn(n: usize) -> String {
    let full = drivers_sn(0);
    let head = full.split("die ").next().unwrap();
    let mut s = String::from(head);
    let sides = |k: usize| 3 + k % 4;
    for k in 0..n {
        let _ = writeln!(
            s,
            "sdc set_input_transition 0.02 [get_ports {{a{k} b{k} e{k}}}]\n\
             sdc set_input_delay 0.1 -clock clk [get_ports {{a{k} b{k} e{k}}}]\n\
             sdc set_output_delay 9.7 -clock clk [get_ports y{k}]\n\
             sdc set_load 0.01 [get_ports y{k}]"
        );
        for j in 0..sides(k) {
            let _ = writeln!(
                s,
                "sdc set_output_delay 7.0 -clock clk [get_ports z{k}_{j}]\n\
                 sdc set_load 0.005 [get_ports z{k}_{j}]"
            );
        }
    }
    let rows = i32::try_from(n).unwrap();
    let _ = writeln!(s, "die 0 0 100000 {}", rows * 80_000 + 20_000);
    let _ = writeln!(s, "pin clk 0 0");
    let mut ins = Vec::new();
    let mut outs = Vec::new();
    let mut cells = String::new();
    for k in 0..n {
        let y = i32::try_from(k).unwrap() * 80_000 + 10_000;
        let _ = writeln!(
            s,
            "pin a{k} 0 {y}\npin b{k} 0 {}\npin e{k} 0 {}\npin y{k} 100000 {y}\n\
             place d{k} 30000 {y}\nplace c{k} 60000 {y}",
            y + 2_000,
            y + 4_000,
        );
        ins.extend([format!("a{k}"), format!("b{k}"), format!("e{k}")]);
        outs.push(format!("y{k}"));
        let _ = writeln!(
            cells,
            "  sky130_fd_sc_hd__nand2_4 d{k} (.A(a{k}), .B(b{k}), .Y(w{k}));\n  \
             sky130_fd_sc_hd__nand2_4 c{k} (.A(w{k}), .B(e{k}), .Y(y{k}));"
        );
        for j in 0..sides(k) {
            let sy = y + 10_000 * (i32::try_from(j).unwrap() + 1);
            let _ = writeln!(s, "pin z{k}_{j} 100000 {sy}\nplace s{k}_{j} 60000 {sy}");
            outs.push(format!("z{k}_{j}"));
            let _ = writeln!(
                cells,
                "  sky130_fd_sc_hd__inv_1 s{k}_{j} (.A(w{k}), .Y(z{k}_{j}));"
            );
        }
    }
    let wires = (0..n)
        .map(|k| format!("w{k}"))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(
        s,
        "module top (clk, {}, {});",
        ins.join(", "),
        outs.join(", ")
    );
    let _ = writeln!(s, "  input clk, {};", ins.join(", "));
    let _ = writeln!(s, "  output {};", outs.join(", "));
    let _ = writeln!(s, "  wire {wires};");
    s.push_str(&cells);
    s.push_str("endmodule\n");
    s
}

#[test]
fn the_band_splits_nets_the_same_at_one_and_eight_threads() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/size_band");
    let input = splits_sn(12);
    let run = "netlist(size_band{band_isolate=3})";
    let one = print_at(&format!("{run} threads=1"), &input, "splits.sn", &dir);
    let eight = print_at(&format!("{run} threads=8"), &input, "splits.sn", &dir);
    assert!(!one.starts_with("error"), "{one}");
    // Nets were split, so the runs have the offers and the commit of a split to differ in.
    assert!(
        one.contains("// diag OPT0271: the band sizing kept "),
        "{one}"
    );
    assert!(!one.contains(" and 0 splits of a net in "), "{one}");
    assert_eq!(one, eight);
}

#[test]
fn the_zone_is_sized_the_same_at_one_and_eight_threads() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/size_joint");
    let input = chains_sn(24);
    // A zone as wide as the period holds every chain, so every level has many cells.
    let run = "netlist(size_joint{joint_zone_pct=100.0,joint_passes=6})";
    let one = print_at(&format!("{run} threads=1"), &input, "chains.sn", &dir);
    let eight = print_at(&format!("{run} threads=8"), &input, "chains.sn", &dir);
    assert!(!one.starts_with("error"), "{one}");
    assert!(
        one.contains("// diag OPT0294: the joint sizing ended on the state of iteration "),
        "{one}"
    );
    // Cells of both levels took another member, and the pass ended on an iteration, so the
    // runs have something to differ in.
    assert!(!one.contains("ended on the state of iteration 0 "), "{one}");
    assert!(!one.contains("sky130_fd_sc_hd__nand2_1 p3 ("), "{one}");
    assert!(!one.contains("sky130_fd_sc_hd__nand2_1 q3 ("), "{one}");
    assert_eq!(one, eight);
    // A fault that the sweep reads on the pool threads is taken once on the caller: at eight
    // threads it changes the result as it does at one.
    let fault = Some("joint.no_area_weight");
    let f1 = print_with(
        &format!("{run} threads=1"),
        &input,
        "chains.sn",
        &dir,
        fault,
    );
    let f8 = print_with(
        &format!("{run} threads=8"),
        &input,
        "chains.sn",
        &dir,
        fault,
    );
    assert_ne!(f1, one);
    assert_eq!(f1, f8);
}
