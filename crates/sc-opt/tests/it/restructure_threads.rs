//! The output of `restructure_timing` is the same at any thread count: a design of many cones,
//! each a region of its own, is restructured at one and at eight threads and prints the same
//! netlist, placement and notes; so are the repair rounds, and the buffer trees a repair round
//! builds again.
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

/// `chains` copies of a chain of five NAND gates of the smallest size with long wires, one row of
/// the die per chain and a load of its own at each output, where each call of the setup repair
/// (one pass) sizes up one more gate: no cover changes it, and a repair round that follows the
/// rounds gains.
pub(crate) fn chains_sn(chains: usize) -> String {
    const GATES: usize = 5;
    const STEP: i32 = 150_000;
    let mut s = String::from(
        "sc.netlist 1\nliberty ../../libs/sky130.lib\ntech_lef ../../libs/sky130.tlef\n",
    );
    for cell in [
        "buf_1", "buf_2", "buf_4", "buf_8", "inv_1", "inv_2", "inv_4", "inv_8", "ebufn_2",
        "ebufn_4", "nand2_1", "nand2_2", "nand2_4", "dfxtp_1", "ha_1", "ha_2", "ha_4",
    ] {
        let _ = writeln!(s, "cell_lef ../../libs/sky130_fd_sc_hd__{cell}.lef");
    }
    s.push_str("wire_rc 0.02 0.05\nsdc create_clock -name clk -period 0.2\n");
    let ins: Vec<String> = (0..chains)
        .flat_map(|c| {
            std::iter::once(format!("a{c}")).chain((0..GATES).map(move |i| format!("b{c}_{i}")))
        })
        .collect();
    let outs: Vec<String> = (0..chains).map(|c| format!("y{c}")).collect();
    let _ = writeln!(
        s,
        "sdc set_input_delay 0 -clock clk [get_ports {{{}}}]",
        ins.join(" ")
    );
    let _ = writeln!(
        s,
        "sdc set_input_transition 0.02 [get_ports {{{}}}]",
        ins.join(" ")
    );
    let _ = writeln!(
        s,
        "sdc set_output_delay 0 -clock clk [get_ports {{{}}}]",
        outs.join(" ")
    );
    // Each output has a load of its own, so the worst chain is one and the repair rounds gain.
    for c in 0..chains {
        let _ = writeln!(s, "sdc set_load 0.{:03} [get_ports y{c}]", 5 + 2 * c);
    }
    let n = i32::try_from(chains).unwrap();
    let width = STEP * i32::try_from(GATES + 1).unwrap();
    let _ = writeln!(s, "die 0 0 {width} {}", n * 100_000);
    for c in 0..n {
        let y = c * 100_000;
        let _ = writeln!(s, "pin a{c} 0 {}", y + 50_000);
        for i in 0..GATES {
            let x = STEP * (i32::try_from(i).unwrap() + 1);
            let _ = writeln!(s, "pin b{c}_{i} {x} {}", y + 70_000);
        }
        let _ = writeln!(s, "pin y{c} {width} {}", y + 50_000);
    }
    for c in 0..n {
        for i in 0..GATES {
            let x = STEP * (i32::try_from(i).unwrap() + 1);
            let _ = writeln!(s, "place g{c}_{i} {x} {}", c * 100_000 + 50_000);
        }
    }
    let mut ports = Vec::new();
    for c in 0..chains {
        ports.push(format!("a{c}"));
        ports.extend((0..GATES).map(|i| format!("b{c}_{i}")));
        ports.push(format!("y{c}"));
    }
    let _ = writeln!(s, "module top ({});", ports.join(", "));
    for c in 0..chains {
        let _ = writeln!(s, "  input a{c};");
        for i in 0..GATES {
            let _ = writeln!(s, "  input b{c}_{i};");
        }
        let _ = writeln!(s, "  output y{c};");
        for i in 0..GATES - 1 {
            let _ = writeln!(s, "  wire n{c}_{i};");
        }
    }
    for c in 0..chains {
        for i in 0..GATES {
            let a = if i == 0 {
                format!("a{c}")
            } else {
                format!("n{c}_{}", i - 1)
            };
            let o = if i == GATES - 1 {
                format!("y{c}")
            } else {
                format!("n{c}_{i}")
            };
            let _ = writeln!(
                s,
                "  sky130_fd_sc_hd__nand2_1 g{c}_{i} (.A({a}), .B(b{c}_{i}), .Y({o}));"
            );
        }
    }
    s.push_str("endmodule\n");
    s
}

#[test]
fn many_regions_are_restructured_the_same_at_one_and_eight_threads() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/restructure_timing");
    let input = cones_sn(24);
    let run =
        "netlist(restructure_timing{wire=\"steiner\",delay_calc=\"correlate\",repair_rounds=0})";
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

#[test]
fn repair_rounds_are_kept_the_same_at_one_and_eight_threads() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/restructure_timing");
    let input = chains_sn(6);
    let run = "netlist(restructure_timing{wire=\"steiner\",delay_calc=\"correlate\",max_passes=1,repair_rounds=4,repair_rebuffer=false})";
    let one = print_at(&format!("{run} threads=1"), &input, "chains.sn", &dir);
    let eight = print_at(&format!("{run} threads=8"), &input, "chains.sn", &dir);
    // The first repair round is kept (`OPT0256`), so the runs have the sizes of its repair to
    // differ in.
    assert!(!one.starts_with("error"), "{one}");
    assert!(
        one.contains("// diag OPT0256: repair round 1 "),
        "no kept repair round:\n{one}"
    );
    assert_eq!(one, eight);
}

/// `trees` copies of the net of the case
/// `a_repair_round_builds_the_buffer_trees_of_the_failing_roots_again`: a weak driver `d<k>`
/// with three small buffers in front of nine sinks spread over a square of the die, one square
/// per copy and other output delays in each, so the trees differ. The driver and the sinks are
/// marked, so no cover and no size changes them and the gain of a repair round is its trees.
pub(crate) fn trees_sn(trees: usize) -> String {
    // The sinks: the buffer in front, whether an inverter, the place and the output delay in ps.
    const SINKS: [(usize, bool, i32, i32, u32); 9] = [
        (1, true, 88_000, 268_000, 8),
        (2, false, 189_000, 184_000, 63),
        (2, true, 246_000, 142_000, 26),
        (1, false, 111_000, 69_000, 7),
        (1, false, 230_000, 91_000, 67),
        (2, true, 248_000, 217_000, 70),
        (0, true, 74_000, 178_000, 73),
        (0, false, 265_000, 285_000, 75),
        (0, false, 217_000, 199_000, 46),
    ];
    const BUFFERS: [(i32, i32); 3] = [(59_000, 231_000), (58_000, 102_000), (35_000, 115_000)];
    const STEP: i32 = 300_000;
    let mut s = String::from(
        "sc.netlist 1\nliberty ../../libs/sky130.lib\ntech_lef ../../libs/sky130.tlef\n",
    );
    for cell in [
        "buf_1", "buf_2", "buf_4", "buf_8", "inv_1", "inv_2", "inv_4", "inv_8", "ebufn_2",
        "ebufn_4", "nand2_1", "nand2_2", "nand2_4", "dfxtp_1", "ha_1", "ha_2", "ha_4",
    ] {
        let _ = writeln!(s, "cell_lef ../../libs/sky130_fd_sc_hd__{cell}.lef");
    }
    s.push_str("wire_rc 0.001 0.2\nsdc create_clock -name clk -period 0.3\n");
    let n = i32::try_from(trees).unwrap();
    for k in 0..trees {
        let _ = writeln!(s, "sdc set_input_delay 0 -clock clk [get_ports a{k}]");
        let _ = writeln!(s, "sdc set_input_transition 0.02 [get_ports a{k}]");
        for (i, &(.., delay)) in SINKS.iter().enumerate() {
            // Another output delay in each copy, so the trees are not copies of one plan.
            let ps = delay + 3 * u32::try_from((k * (i + 1)) % 7).unwrap();
            let _ = writeln!(
                s,
                "sdc set_output_delay 0.{ps:03} -clock clk [get_ports y{k}_{i}]"
            );
        }
    }
    let marked: Vec<String> = (0..trees)
        .flat_map(|k| {
            std::iter::once(format!("d{k}"))
                .chain((0..SINKS.len()).map(move |i| format!("s{k}_{i}")))
        })
        .collect();
    let _ = writeln!(s, "sdc set_dont_touch [get_cells {{{}}}]", marked.join(" "));
    let _ = writeln!(s, "die 0 0 {STEP} {}", n * STEP);
    for k in 0..n {
        let y0 = k * STEP;
        let _ = writeln!(s, "pin a{k} 0 {}", y0 + 150_000);
        for (i, &(_, _, x, y, _)) in SINKS.iter().enumerate() {
            let _ = writeln!(s, "pin y{k}_{i} {} {}", x + 8000, y0 + y);
        }
    }
    for k in 0..n {
        let y0 = k * STEP;
        let _ = writeln!(s, "place d{k} 5000 {}", y0 + 150_000);
        for (b, &(x, y)) in BUFFERS.iter().enumerate() {
            let _ = writeln!(s, "place b{k}_{b} {x} {}", y0 + y);
        }
        for (i, &(_, _, x, y, _)) in SINKS.iter().enumerate() {
            let _ = writeln!(s, "place s{k}_{i} {x} {}", y0 + y);
        }
    }
    let mut ports = Vec::new();
    for k in 0..trees {
        ports.push(format!("a{k}"));
        ports.extend((0..SINKS.len()).map(|i| format!("y{k}_{i}")));
    }
    let _ = writeln!(s, "module top ({});", ports.join(", "));
    for k in 0..trees {
        let _ = writeln!(s, "  input a{k};");
        for i in 0..SINKS.len() {
            let _ = writeln!(s, "  output y{k}_{i};");
        }
        let _ = writeln!(s, "  wire w{k};");
        for b in 0..BUFFERS.len() {
            let _ = writeln!(s, "  wire n{k}_{b};");
        }
    }
    for k in 0..trees {
        let _ = writeln!(s, "  sky130_fd_sc_hd__inv_1 d{k} (.A(a{k}), .Y(w{k}));");
        for b in 0..BUFFERS.len() {
            let _ = writeln!(
                s,
                "  sky130_fd_sc_hd__buf_1 b{k}_{b} (.A(w{k}), .X(n{k}_{b}));"
            );
        }
        for (i, &(b, inv, ..)) in SINKS.iter().enumerate() {
            let (cell, pin) = if inv { ("inv_1", "Y") } else { ("buf_1", "X") };
            let _ = writeln!(
                s,
                "  sky130_fd_sc_hd__{cell} s{k}_{i} (.A(n{k}_{b}), .{pin}(y{k}_{i}));"
            );
        }
    }
    s.push_str("endmodule\n");
    s
}

#[test]
fn a_repair_round_builds_its_trees_the_same_at_one_and_eight_threads() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/restructure_timing");
    let input = trees_sn(12);
    let run =
        "netlist(restructure_timing{wire=\"steiner\",delay_calc=\"correlate\",repair_rounds=2})";
    let one = print_at(&format!("{run} threads=1"), &input, "trees.sn", &dir);
    let eight = print_at(&format!("{run} threads=8"), &input, "trees.sn", &dir);
    assert!(!one.starts_with("error"), "{one}");
    // The first repair round builds the trees of all twelve roots again (`OPT0262`) and is kept
    // (`OPT0256`), so the runs have twelve plans of one level to differ in.
    assert!(
        one.contains("// diag OPT0262: repair round 1 after the restructuring built the buffer trees of the roots below slack 0 again before its repair: 12 roots got a new tree, 36 buffers out, "),
        "the trees were not built again:\n{one}"
    );
    assert!(
        one.contains("// diag OPT0256: repair round 1 after the restructuring built the buffer trees of the roots below slack 0 again and ran "),
        "no kept repair round:\n{one}"
    );
    for k in 0..12 {
        assert!(
            !one.contains(&format!(" b{k}_0 (")),
            "b{k}_0 is still there:\n{one}"
        );
    }
    assert_eq!(one, eight);
}
