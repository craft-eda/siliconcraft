//! The constraint and placement lines of the netlist text (`sc.netlist 1`).
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_libbuild::netlist_text::NetlistText;

fn libs() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("../sc-cmd-timing/tests/libs")
}

const HEAD: &str = "sc.netlist 1\nliberty timing.lib\ntech_lef timing.tlef\n\
cell_lef sky130_fd_sc_hd__inv_1.lef\ncell_lef sky130_fd_sc_hd__buf_1.lef\n\
cell_lef sky130_fd_sc_hd__buf_2.lef\ncell_lef sky130_fd_sc_hd__buf_4.lef\n\
cell_lef sky130_fd_sc_hd__inv_2.lef\ncell_lef sky130_fd_sc_hd__nand2_1.lef\n\
cell_lef sky130_fd_sc_hd__and2_1.lef\ncell_lef sky130_fd_sc_hd__dfxtp_1.lef\n";

const BODY: &str = "module top (clk, a, y);\n  input clk, a;\n  output y;\n  \
sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(y));\nendmodule\n";

fn read(extra: &str) -> Result<NetlistText, Vec<sc_api::diag::Diagnostic>> {
    NetlistText::read(&format!("{HEAD}{extra}{BODY}"), "t.sn", &libs())
}

fn first_error(extra: &str) -> (String, String) {
    let ds = read(extra).err().unwrap();
    let d = ds
        .iter()
        .find(|d| d.severity() == sc_api::diag::Severity::Error)
        .unwrap();
    (d.code().as_str().to_owned(), d.message.clone())
}

#[test]
fn constraints_die_and_placement_read_and_print_again() {
    let t = read(
        "wire_rc 0.002 0.15\nsdc create_clock -name clk -period 1 [get_ports clk]\n\
         sdc set_output_delay 0.1 -clock clk [get_ports y]\ndie 0 0 1000 2000\n\
         pin a 0 500\nplace g0 100 200 FS fixed\n",
    )
    .unwrap();
    assert_eq!(t.wire_rc(), Some((0.002, 0.15)));
    assert!(t.notes().iter().all(|d| d.code().as_str() != "LB0154"));
    let p = t.print().unwrap();
    for l in [
        "wire_rc 0.002 0.15\n",
        "sdc create_clock -name clk -period 1 [get_ports clk]\n",
        "sdc set_output_delay 0.1 -clock clk [get_ports y]\n",
        "die 0 0 1000 2000\n",
        "pin a 0 500\n",
        "place g0 100 200 FS fixed\n",
    ] {
        assert!(p.contains(l), "{l:?} missing in\n{p}");
    }
}

#[test]
fn a_text_with_placement_and_no_wire_rc_has_the_note() {
    let t = read("die 0 0 10 10\n").unwrap();
    let n: Vec<_> = t
        .notes()
        .iter()
        .filter(|d| d.code().as_str() == "LB0154")
        .collect();
    assert_eq!(n.len(), 1);
    assert!(
        n[0].message.contains("no `wire_rc` line"),
        "{}",
        n[0].message
    );
    assert!(
        read("")
            .unwrap()
            .notes()
            .iter()
            .all(|d| d.code().as_str() != "LB0154")
    );
}

#[test]
fn a_command_outside_the_subset_is_lb0151() {
    let (c, m) = first_error("sdc set_false_path -from [get_ports a]\n");
    assert_eq!(c, "LB0151");
    assert!(
        m.contains("`set_false_path`") && m.contains("line 12"),
        "{m}"
    );
}

#[test]
fn malformed_lines_are_lb0152() {
    for (line, want) in [
        ("die 0 0 10\n", "`die <x0> <y0> <x1> <y1>`"),
        ("die 10 0 0 10\n", "not in order"),
        ("die 0 0 1 1\ndie 0 0 1 1\n", "a second `die` line"),
        ("wire_rc 1\n", "`wire_rc <kOhm per um> <fF per um>`"),
        ("wire_rc -1 1\n", "not a number of at least 0"),
        ("wire_rc 1 1\nwire_rc 1 1\n", "a second `wire_rc` line"),
        ("place g0 1 x\n", "y is `x`"),
        ("place g0 1 2 Q\n", "`Q` is not an orientation"),
        ("place g0 1 2\nplace g0 3 4\n", "`g0` is placed twice"),
        ("pin a 1 2 N fixed\n", "a `pin` line is"),
    ] {
        let (c, m) = first_error(line);
        assert_eq!(c, "LB0152", "{line:?}: {m}");
        assert!(m.contains(want), "{line:?}: {m}");
    }
}

#[test]
fn unknown_names_are_lb0153() {
    let (c, m) = first_error("place nope 1 2 N\n");
    assert_eq!(c, "LB0153");
    assert!(m.contains("`nope` is no instance of the top module"), "{m}");
    let (c, m) = first_error("pin nope 1 2\n");
    assert_eq!(c, "LB0153");
    assert!(m.contains("`nope` is no port of the top module"), "{m}");
}
