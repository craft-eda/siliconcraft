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

fn read(extra: &str) -> Result<NetlistText, Vec<craft_api::diag::Diagnostic>> {
    NetlistText::read(&format!("{HEAD}{extra}{BODY}"), "t.sn", &libs())
}

fn first_error(extra: &str) -> (String, String) {
    let ds = read(extra).err().unwrap();
    let d = ds
        .iter()
        .find(|d| d.severity() == craft_api::diag::Severity::Error)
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
    assert!(
        m.contains("`nope` is no instance of the design by its path from the top"),
        "{m}"
    );
    let (c, m) = first_error("pin nope 1 2\n");
    assert_eq!(c, "LB0153");
    assert!(m.contains("`nope` is no port of the top module"), "{m}");
}

const HIER: &str = "module sub (a, y);\n  input a;\n  output y;\n  \
sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(y));\nendmodule\n\
module top (a, y, z);\n  input a;\n  output y, z;\n  sub u0 (.a(a), .y(y));\n  \
sky130_fd_sc_hd__inv_1 g1 (.A(a), .Y(z));\nendmodule\n";

#[test]
fn an_instance_below_the_top_is_placed_by_its_path() {
    let text =
        format!("{HEAD}wire_rc 0.002 0.15\nplace u0/g0 100 200\nplace g1 300 400 FS\n{HIER}");
    let t = NetlistText::read(&text, "t.sn", &libs()).unwrap();
    let p = t.print().unwrap();
    assert!(p.contains("place u0/g0 100 200\n"), "{p}");
    assert!(p.contains("place g1 300 400 FS\n"), "{p}");
    let (c, m) = {
        let text = format!("{HEAD}wire_rc 0.002 0.15\nplace u0/nope 1 2\n{HIER}");
        let d = NetlistText::read(&text, "t.sn", &libs()).err().unwrap();
        (d[0].code().as_str().to_owned(), d[0].message.clone())
    };
    assert_eq!(c, "LB0153");
    assert!(
        m.contains("`u0/nope` is no instance of the design by its path"),
        "{m}"
    );
}

#[test]
fn a_placed_instance_of_a_module_with_two_instances_is_lb0155() {
    let two = HIER
        .replace(
            "sub u0 (.a(a), .y(y));",
            "sub u0 (.a(a), .y(y));\n  sub u1 (.a(a), .y(z));",
        )
        .replace("sky130_fd_sc_hd__inv_1 g1 (.A(a), .Y(z));", "");
    let text = format!("{HEAD}wire_rc 0.002 0.15\n{two}");
    let mut t = NetlistText::read(&text, "t.sn", &libs()).unwrap();
    let inst = {
        let d = t.db().snapshot().design;
        (0..d.insts.len())
            .map(craft_core::id::InstId::new)
            .find(|&i| d.inst_name(i) == "g0")
            .unwrap()
    };
    let mut x = t.db_mut().begin();
    x.place(
        inst,
        craft_core::geom::Point { x: 1, y: 2 },
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("t");
    let e = t.print().err().unwrap();
    assert_eq!(e.code().as_str(), "LB0155", "{e:?}");
    assert!(
        e.message.contains("`g0`") && e.message.contains("has no path from the top"),
        "{}",
        e.message
    );
}

#[test]
fn an_escaped_name_with_a_slash_makes_a_path_that_two_instances_have() {
    // `\u0/g0 ` in the top and `g0` in the module of `u0` are both `u0/g0`.
    let text = format!(
        "{HEAD}wire_rc 0.002 0.15\nplace u0/g0 100 200\n{}",
        HIER.replace(
            "sky130_fd_sc_hd__inv_1 g1 (.A(a), .Y(z));",
            "sky130_fd_sc_hd__inv_1 \\u0/g0  (.A(a), .Y(z));"
        )
    );
    let d = NetlistText::read(&text, "t.sn", &libs()).err().unwrap();
    assert_eq!(d[0].code().as_str(), "LB0160", "{}", d[0].message);
    assert!(d[0].message.contains("`u0/g0`"), "{}", d[0].message);
    // Not named by a `place` line, the design reads; printing its placement is refused.
    let text = format!(
        "{HEAD}wire_rc 0.002 0.15\n{}",
        HIER.replace(
            "sky130_fd_sc_hd__inv_1 g1 (.A(a), .Y(z));",
            "sky130_fd_sc_hd__inv_1 \\u0/g0  (.A(a), .Y(z));"
        )
    );
    let mut t = NetlistText::read(&text, "t.sn", &libs()).unwrap();
    let ids: Vec<craft_core::id::InstId> = {
        let d = t.db().snapshot().design;
        (0..d.insts.len())
            .map(craft_core::id::InstId::new)
            .filter(|&i| matches!(d.insts.master.get(i.raw()), craft_db::MasterRef::LibCell(_)))
            .collect()
    };
    let mut x = t.db_mut().begin();
    for (k, &i) in ids.iter().enumerate() {
        x.place(
            i,
            craft_core::geom::Point {
                x: i32::try_from(k).unwrap() + 1,
                y: 2,
            },
            craft_core::geom::Orient::N,
            craft_db::PlaceStatus::Placed,
        )
        .unwrap();
    }
    let _ = x.commit("t");
    let e = t.print().err().unwrap();
    assert_eq!(e.code().as_str(), "LB0160", "{}", e.message);
}

#[test]
fn rows_read_and_print_again() {
    let t = read(
        "wire_rc 0.002 0.15\ndie 0 0 46000 5440\nrow r0 unithd 0 0 N 100 460 0\n\
         row r1 unithd 0 2720 FS 100 460 0\n",
    )
    .unwrap();
    let p = t.print().unwrap();
    for l in [
        "row r0 unithd 0 0 N 100 460 0\n",
        "row r1 unithd 0 2720 FS 100 460 0\n",
    ] {
        assert!(p.contains(l), "{l:?} missing in\n{p}");
    }
    // Rows alone place nothing that needs a wire model.
    assert!(
        read("row r0 unithd 0 0 N 1 460 0\n")
            .unwrap()
            .notes()
            .iter()
            .all(|d| d.code().as_str() != "LB0154")
    );
}

#[test]
fn malformed_rows_are_lb0164() {
    for (line, want) in [
        ("row r0 unithd 0 0 N 100 460\n", "a `row` line is"),
        (
            "row r0 unithd 0 0 Q 100 460 0\n",
            "`Q` is not an orientation",
        ),
        ("row r0 unithd 0 0 N 0 460 0\n", "the count is `0`"),
        ("row r0 unithd 0 y N 1 460 0\n", "y is `y`"),
        ("row r0 unithd 0 0 N 1 460 z\n", "the step y is `z`"),
    ] {
        let (c, m) = first_error(line);
        assert_eq!(c, "LB0164", "{line:?}: {m}");
        assert!(m.contains(want), "{line:?}: {m}");
    }
}
