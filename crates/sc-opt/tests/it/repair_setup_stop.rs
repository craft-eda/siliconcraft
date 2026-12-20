//! The stop of the setup repair on a design where the old stop of the published search (the fix
//! rate of the total negative slack, which may act from pass 1000 on) ended the main phase with
//! endpoints that sizing repairs still failing.
//!
//! The design is made here, not written as a case file, because it needs more than a thousand
//! passes: two chains of buffers that `set_dont_touch` marks, from two ports with the same input
//! delay. Every tap of both chains drives many registers: endpoints with no move, one pass each,
//! which improve nothing. Every second tap of chain `b` also drives one register through a weak
//! buffer whose load is a long wire: an endpoint that sizing improves. Both chains have the same
//! delays, so the weak endpoints sit between the taps in the worst-first order. A register
//! behind a third port with a much later input delay holds the worst slack, so a resize on
//! chain `b` that slows a deeper weak endpoint a little does not lower it. The total
//! is so large that the gain of one weak endpoint is far below the share of it the old rule asks
//! for in 100 passes, so it stopped once the endpoints with no move had used up its first 1000
//! passes; the patience counts only the passes since the last gain, and the gains come often
//! enough, so the repair walks every endpoint.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::fmt::Write as _;
use std::path::Path;

use crate::netlist_host::print_at;

/// The taps of each chain.
const TAPS: usize = 40;
/// The registers on each tap of chain `a`.
const PER_TAP: usize = 40;

/// The netlist text of the design, with the library lines relative to the cases of
/// `tests/passes/repair_setup/`.
fn design() -> String {
    let lib = "../../libs";
    let mut t = String::from("sc.netlist 1\n");
    writeln!(t, "liberty {lib}/sky130.lib\ntech_lef {lib}/sky130.tlef").unwrap();
    // Every cell of the test library needs its LEF.
    for c in [
        "buf_1", "buf_2", "buf_4", "buf_8", "inv_1", "inv_2", "inv_4", "inv_8", "ebufn_2",
        "ebufn_4", "nand2_1", "nand2_2", "nand2_4", "dfxtp_1", "ha_1", "ha_2", "ha_4",
    ] {
        writeln!(t, "cell_lef {lib}/sky130_fd_sc_hd__{c}.lef").unwrap();
    }
    t.push_str("wire_rc 0.001 1.0\n");
    t.push_str("sdc create_clock -name clk -period 0.5 [get_ports clk]\n");
    t.push_str("sdc set_input_delay 0.5 -clock clk [get_ports {a b}]\n");
    t.push_str("sdc set_input_delay 20 -clock clk [get_ports c]\n");
    t.push_str("sdc set_input_transition 0.02 [get_ports {a b c}]\n");
    let (mut cells, mut nets) = (Vec::new(), Vec::new());
    let (mut place, mut body, mut wires) = (
        String::from("place fc 4000 280000\n"),
        String::from("  sky130_fd_sc_hd__dfxtp_1 fc (.CLK(clk), .D(c), .Q(qc));\n"),
        String::from("  wire qc;\n"),
    );
    let (mut prev_a, mut prev_b) = ("a".to_owned(), "b".to_owned());
    for k in 0..TAPS {
        let x = 4000 + k * 5000;
        let (na, nb) = (format!("na_{k}"), format!("nb_{k}"));
        writeln!(wires, "  wire {na};\n  wire {nb};").unwrap();
        writeln!(
            body,
            "  sky130_fd_sc_hd__buf_8 ha_{k} (.A({prev_a}), .X({na}));"
        )
        .unwrap();
        writeln!(
            body,
            "  sky130_fd_sc_hd__buf_8 hb_{k} (.A({prev_b}), .X({nb}));"
        )
        .unwrap();
        writeln!(place, "place ha_{k} {x} 20000\nplace hb_{k} {x} 160000").unwrap();
        cells.extend([format!("ha_{k}"), format!("hb_{k}")]);
        nets.extend([na.clone(), nb.clone()]);
        // The same registers on both chains, so both have the same delays.
        for (c, n, y) in [("a", &na, 23_000), ("b", &nb, 123_000)] {
            for j in 0..PER_TAP {
                writeln!(wires, "  wire q{c}_{k}_{j};").unwrap();
                writeln!(
                    body,
                    "  sky130_fd_sc_hd__dfxtp_1 f{c}_{k}_{j} (.CLK(clk), .D({n}), .Q(q{c}_{k}_{j}));"
                )
                .unwrap();
                writeln!(place, "place f{c}_{k}_{j} {x} {}", y + j * 1000).unwrap();
            }
        }
        if k % 2 == 0 {
            // A marked buffer in front of the weak one keeps the load of chain `b` the same
            // whatever the weak buffer becomes.
            writeln!(wires, "  wire ni_{k};\n  wire nx_{k};\n  wire qx_{k};").unwrap();
            writeln!(
                body,
                "  sky130_fd_sc_hd__buf_8 i_{k} (.A({nb}), .X(ni_{k}));"
            )
            .unwrap();
            writeln!(
                body,
                "  sky130_fd_sc_hd__buf_1 w_{k} (.A(ni_{k}), .X(nx_{k}));"
            )
            .unwrap();
            writeln!(place, "place i_{k} {x} 161000").unwrap();
            cells.push(format!("i_{k}"));
            nets.push(format!("ni_{k}"));
            writeln!(
                body,
                "  sky130_fd_sc_hd__dfxtp_1 fx_{k} (.CLK(clk), .D(nx_{k}), .Q(qx_{k}));"
            )
            .unwrap();
            writeln!(place, "place w_{k} {x} 163000\nplace fx_{k} {x} 193000").unwrap();
        }
        (prev_a, prev_b) = (na, nb);
    }
    writeln!(t, "sdc set_dont_touch [get_cells {{{}}}]", cells.join(" ")).unwrap();
    writeln!(t, "sdc set_dont_touch [get_nets {{{}}}]", nets.join(" ")).unwrap();
    t.push_str("die 0 0 300000 300000\npin clk 0 10000\npin a 0 20000\npin b 0 160000\n");
    t.push_str("pin c 0 280000\n");
    t.push_str(&place);
    t.push_str("module top (clk, a, b, c);\n  input clk, a, b, c;\n");
    t.push_str(&wires);
    t.push_str(&body);
    t.push_str("endmodule\n");
    t
}

#[test]
fn the_repair_sizes_every_weak_driver_behind_a_thousand_endpoints_with_no_move() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/repair_setup");
    // The weak endpoints lie far above the worst slack of the register behind `c`: the critical
    // window is set wide, so the repair works on them.
    let out = print_at(
        "netlist(repair_setup{crit_window_pct=1000000})",
        &design(),
        "repair_setup_stop.sn",
        &dir,
    );
    let weak = (0..TAPS).step_by(2).count();
    let left: Vec<&str> = out
        .lines()
        .filter(|l| l.trim_start().starts_with("sky130_fd_sc_hd__buf_1 w_"))
        .collect();
    assert!(
        left.is_empty(),
        "{} of {weak} left weak: {left:?}",
        left.len()
    );
    // The main phase walked every endpoint: no stop ended it. (The last gasp, which has no
    // move at any endpoint, stops after its patience.)
    assert!(
        !out.contains("OPT0144: the main phase") && !out.contains("OPT0142"),
        "{out}"
    );
    // The main phase found no move at every register of the chains and at the one of `c`.
    let no_move: usize = out
        .lines()
        .find_map(|l| l.strip_prefix("// diag OPT0126: "))
        .and_then(|l| l.split_whitespace().next())
        .unwrap()
        .parse()
        .unwrap();
    assert!(no_move > 2 * TAPS * PER_TAP, "{no_move}");
}

/// The stop counts passes, so a phase stops at the same pass at one and at four threads.
#[test]
fn a_phase_stops_at_the_same_pass_at_one_and_four_threads() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/repair_setup");
    let name = "a_phase_stops_after_its_patience.sn";
    let text = std::fs::read_to_string(dir.join(name)).unwrap();
    let run = text
        .lines()
        .find_map(|l| l.strip_prefix("# RUN: "))
        .unwrap()
        .to_owned();
    let mut input = text
        .lines()
        .filter(|l| !l.starts_with("# "))
        .collect::<Vec<_>>()
        .join("\n");
    input.push('\n');
    let one = print_at(&format!("{run} threads=1"), &input, name, &dir);
    let four = print_at(&format!("{run} threads=4"), &input, name, &dir);
    assert!(
        one.contains("// diag OPT0144: the main phase stopped"),
        "{one}"
    );
    assert_eq!(one, four);
}
