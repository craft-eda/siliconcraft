//! `set_dont_touch` on a placed sky130 netlist (needs `SC_SKY130_HD`): the SDC marks the driver
//! `d0` and the net `w1` and a flop on `w2`; `opt.buffer_trees` buffers the nets of the marked
//! driver and of the marked flop (the instances stay as they are), leaves the marked net as it
//! is, and gives one `OPT0090` note for it.
#![allow(clippy::unwrap_used, clippy::too_many_lines, reason = "test code")]

use std::fmt::Write as _;

use sc_core::id::{InstId, NetId};
use sc_core::names::NameLookup as _;
use sc_db::{Design, MasterRef};
use serde_json::json;

use super::opt_buffer::{BUF, setup_with};
use super::synth_check::{call, emitted};

const DFF: &str = "sky130_fd_sc_hd__dfxtp_1";
/// The flops behind `d0`, `d1` and `d2`: three nets, each beyond one stage of the largest buffer.
const SINKS: [usize; 3] = [400, 250, 180];
const SDC: &str = "set_input_delay 1 -clock clk [get_ports {a b}]\n\
                   set_input_transition 0.02 [get_ports {a b}]\n";

fn design() -> String {
    let mut v = String::from("module top (input clk, input a, input b);\n");
    for (k, &n) in SINKS.iter().enumerate() {
        writeln!(v, "  wire w{k};\n  {BUF} d{k} (.A(a), .X(w{k}));").unwrap();
        for i in 0..n {
            writeln!(
                v,
                "  wire q{k}_{i};\n  {DFF} f{k}_{i} (.CLK(clk), .D(w{k}), .Q(q{k}_{i}));"
            )
            .unwrap();
        }
    }
    v.push_str("endmodule\n");
    v
}

fn inst(d: &Design, name: &str) -> InstId {
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == name)
        .unwrap()
}

fn net(d: &Design, name: &str) -> NetId {
    (0..d.nets.len())
        .map(NetId::new)
        .find(|&n| d.nets.is_alive(n) && d.name(*d.nets.name.get(n.raw())) == name)
        .unwrap()
}

/// The pins on `n`: the count of the loads and of the drivers is what a tree changes.
fn pins_on(d: &Design, n: NetId) -> usize {
    (0..d.pins.len())
        .filter(|&p| *d.pins.alive.get(p) && *d.pins.net.get(p) == Some(n))
        .count()
}

fn run(
    sdc: &str,
) -> (
    Design,
    Design,
    Vec<sc_api::diag::Diagnostic>,
    serde_json::Value,
) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &design(), 150, &format!("{SDC}{sdc}"));
    call(
        &reg,
        &mut c,
        "floorplan.init",
        json!({"utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0,
               "site": "unithd", "io_layers_horizontal": ["met3"],
               "io_layers_vertical": ["met2"], "pins": "even"}),
    )
    .unwrap();
    call(&reg, &mut c, "place.global", json!({"init": "center"})).unwrap();
    let _ = emitted(&mut c);
    let before = c.db.snapshot().design;
    let out = call(&reg, &mut c, "opt.buffer_trees", json!({})).unwrap();
    let notes = emitted(&mut c);
    (before, c.db.snapshot().design, notes, out)
}

#[test]
fn a_marked_net_stays_a_marked_instance_stays_and_each_is_named_once() {
    let (before, after, notes, out) = run(
        "set_dont_touch [get_cells d0]\nset_dont_touch [get_nets w1]\n\
         set_dont_touch [get_cells f2_0]\n",
    );
    assert!(out["buffers"].as_u64().unwrap() > 0, "{out}");
    let (w0, w1, w2) = (net(&before, "w0"), net(&before, "w1"), net(&before, "w2"));
    // The marked net keeps every pin; the nets of the marked driver and of the marked flop get
    // their trees, and the marked instances are as they were.
    assert_eq!(pins_on(&after, w1), pins_on(&before, w1));
    assert!(pins_on(&after, w0) < pins_on(&before, w0));
    assert!(pins_on(&after, w2) < pins_on(&before, w2));
    for name in ["d0", "f2_0"] {
        let i = inst(&before, name);
        assert_eq!(
            *after.insts.master.get(i.raw()),
            *before.insts.master.get(i.raw()),
            "{name}"
        );
    }
    // One note, for the net.
    let hits: Vec<&str> = notes
        .iter()
        .filter(|n| n.code().as_str() == "OPT0090")
        .map(|n| n.message.as_str())
        .collect();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert!(
        hits[0].starts_with("`opt.buffer_trees` left net `w1` of module `top` as it is"),
        "{}",
        hits[0]
    );
    assert!(hits[0].ends_with("so no buffer was made"), "{}", hits[0]);
}

#[test]
fn without_the_marks_the_same_nets_get_trees() {
    let (before, after, notes, _) = run("");
    for w in ["w0", "w1", "w2"] {
        let n = net(&before, w);
        assert!(pins_on(&after, n) < pins_on(&before, n), "{w}");
    }
    assert!(notes.iter().all(|n| n.code().as_str() != "OPT0090"));
}

#[test]
fn a_later_false_unmarks() {
    let (before, after, notes, _) =
        run("set_dont_touch [get_nets w1]\nset_dont_touch [get_nets w1] false\n");
    let w1 = net(&before, "w1");
    assert!(pins_on(&after, w1) < pins_on(&before, w1));
    assert!(notes.iter().all(|n| n.code().as_str() != "OPT0090"));
    let _ = MasterRef::LibCell;
}
