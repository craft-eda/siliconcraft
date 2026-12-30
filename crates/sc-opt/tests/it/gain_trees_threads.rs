//! The trees of `opt.buffer.gain_trees` are built one net per unit in parallel: the netlist and
//! the notes are the same at one and at eight threads.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::fmt::Write as _;
use std::path::Path;

use crate::netlist_host::print_with;

/// The header of a case of `tests/passes/buffer_trees/` (the library and LEF lines) and its
/// directory.
fn header() -> (String, std::path::PathBuf) {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/buffer_trees");
    let text = std::fs::read_to_string(dir.join(
        "a_net_with_more_sinks_than_the_fanout_bound_gets_a_tree_with_its_critical_sinks_at_the_root.sn",
    ))
    .unwrap();
    let head: Vec<&str> = text
        .lines()
        .filter(|l| !l.starts_with("# "))
        .take_while(|l| !l.starts_with("sdc "))
        .collect();
    (head.join("\n"), dir)
}

/// `nets` drivers in a column, net `i` with `11 + i` inverter sinks in a row whose outputs are
/// ports with output delays that fall along the row, so every net has sinks of several
/// required times and a different count.
fn netlist(nets: usize) -> String {
    let (head, _) = header();
    let mut sdc = String::from(
        "sdc create_clock -name clk -period 10\nsdc set_input_delay 0 -clock clk [get_ports {a}]\n",
    );
    let (mut pins, mut places, mut ports, mut cells) =
        (String::new(), String::new(), Vec::new(), String::new());
    let mut wires = String::new();
    for i in 0..nets {
        let y = 4000 + 6000 * i;
        writeln!(places, "place d{i} 2000 {y}").unwrap();
        writeln!(wires, "  wire w{i};").unwrap();
        writeln!(cells, "  sky130_fd_sc_hd__inv_8 d{i} (.A(a), .Y(w{i}));").unwrap();
        for k in 0..11 + i {
            let x = 8000 + 4000 * k;
            let port = format!("y{i}_{k}");
            #[allow(clippy::cast_precision_loss, reason = "a small count")]
            let delay = 10.0 - 0.2 * (k % 7) as f64;
            writeln!(
                sdc,
                "sdc set_output_delay {delay} -clock clk [get_ports {{{port}}}]"
            )
            .unwrap();
            writeln!(pins, "pin {port} {x} {}", y + 3000).unwrap();
            writeln!(places, "place s{i}_{k} {x} {y}").unwrap();
            writeln!(
                cells,
                "  sky130_fd_sc_hd__inv_1 s{i}_{k} (.A(w{i}), .Y({port}));"
            )
            .unwrap();
            ports.push(port);
        }
    }
    let mut out = format!("{head}\n{sdc}die 0 0 200000 200000\npin a 0 50000\n{pins}{places}");
    writeln!(out, "module top (a, {});", ports.join(", ")).unwrap();
    out.push_str("  input a;\n");
    for p in &ports {
        writeln!(out, "  output {p};").unwrap();
    }
    out.push_str(&wires);
    out.push_str(&cells);
    out.push_str("endmodule\n");
    out
}

#[test]
fn the_gain_trees_are_the_same_at_one_and_eight_threads() {
    let (_, dir) = header();
    let input = netlist(24);
    let run = "netlist(buffer_trees{threshold=1000,gain_trees=true})";
    let one = print_with(&format!("{run} threads=1"), &input, "gain.sn", &dir, None);
    let eight = print_with(&format!("{run} threads=8"), &input, "gain.sn", &dir, None);
    // The 24 nets of the drivers and the net of the input port, which has 24 sinks.
    assert!(
        one.contains("OPT0297: 25 nets that miss their required time"),
        "the 25 nets are taken: {}",
        one.lines()
            .filter(|l| l.contains("OPT0297"))
            .collect::<String>()
    );
    // The net of the port gets none: each of its sinks alone is a stage of the largest buffer.
    assert_eq!(
        one.matches("OPT0005").count(),
        24,
        "every net of a driver gets a tree"
    );
    assert_eq!(one, eight, "the result depends on the thread count");
    // The fault is read once on the caller, so eight threads see it too.
    let faulted = print_with(
        &format!("{run} threads=8"),
        &input,
        "gain.sn",
        &dir,
        Some("trees.gain_no_fill"),
    );
    assert_ne!(
        eight, faulted,
        "trees.gain_no_fill changes nothing at 8 threads"
    );
}
