//! `opt.buffer_trees` on a placed sky130 netlist (needs `SC_SKY130_HD`): trees only on the
//! chosen nets, no resize, no repair round, each buffer inside the box of the pins of its net,
//! a refusal without a placement, the same result at 1 and 8 threads, and the output of
//! `opt.repair_design` on the same design pinned.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::fmt::Write as _;
use std::path::Path;

use sc_api::knob::KnobValue;
use sc_core::id::{InstId, NetId, PinId};
use sc_core::names::NameLookup as _;
use sc_db::{Design, InstOrigin, MasterRef, PlaceStatus};
use sc_kernel::Ctx;
use serde_json::{Value, json};

use super::opt_buffer::{BUF, INV, setup_with};
use super::synth_check::{call, emitted};

const DFF: &str = "sky130_fd_sc_hd__dfxtp_1";
const SINKS: usize = 400;
const WEAK: usize = 40;
const SDC: &str = "set_input_delay 1 -clock clk [get_ports b]\n\
                   set_input_transition 0.02 [get_ports b]\n";

/// `d` (a `buf_1` behind input `a`) drives the data pins of `SINKS` flops: a net beyond one
/// stage of the largest buffer. `e` (a `buf_1` behind input `b`) drives `WEAK` inverters, over
/// its capacitance limit but below the threshold of the tests.
fn design() -> String {
    let mut v = String::from("module top (input clk, input a, input b);\n  wire w, wb;\n");
    writeln!(v, "  {BUF} d (.A(a), .X(w));").unwrap();
    for i in 0..SINKS {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w), .Q(q{i}));"
        )
        .unwrap();
    }
    writeln!(v, "  {BUF} e (.A(b), .X(wb));").unwrap();
    for i in 0..WEAK {
        writeln!(v, "  wire y{i};\n  {INV} s{i} (.A(wb), .Y(y{i}));").unwrap();
    }
    v.push_str("endmodule\n");
    v
}

fn start(dir: &Path, threads: i64) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let (reg, mut c) = setup_with(dir, &design(), 100, SDC);
    c.env
        .knobs
        .insert("run.threads".to_owned(), KnobValue::Int(threads));
    (reg, c)
}

fn place(reg: &sc_app::Registry, c: &mut Ctx) {
    call(
        reg,
        c,
        "floorplan.init",
        json!({"utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0,
               "site": "unithd", "io_layers_horizontal": ["met3"],
               "io_layers_vertical": ["met2"], "pins": "even"}),
    )
    .unwrap();
    call(reg, c, "place.global", json!({"init": "center"})).unwrap();
}

fn run(reg: &sc_app::Registry, c: &mut Ctx, id: &str, threads: usize) -> Value {
    sc_kernel::run_at(threads, || call(reg, c, id, json!({})))
        .unwrap()
        .unwrap_or_else(|e| panic!("{id}: {}: {}", e.code().as_str(), e.message))
}

fn inst(d: &Design, name: &str) -> InstId {
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == name)
        .unwrap()
}

/// The first pin of `i` named `pin`.
fn pin_of(d: &Design, i: InstId, pin: &str) -> Option<u32> {
    (0..d.pins.len()).find(|&p| {
        *d.pins.alive.get(p)
            && *d.pins.inst.get(p) == i
            && **d.names.get(d.pins.port.get(p).raw()) == *pin
    })
}

fn pin_net(d: &Design, i: InstId, pin: &str) -> Option<NetId> {
    pin_of(d, i, pin).and_then(|p| *d.pins.net.get(p))
}

/// Master, place and origin of each instance slot below `n`.
type Row = (bool, MasterRef, i32, i32, PlaceStatus, InstOrigin);

fn rows(d: &Design, n: u32) -> Vec<Row> {
    (0..n)
        .map(|i| {
            let id = InstId::new(i);
            (
                d.insts.is_alive(id),
                *d.insts.master.get(i),
                *d.insts.x.get(i),
                *d.insts.y.get(i),
                *d.insts.status.get(i),
                d.insts.origin_of(id),
            )
        })
        .collect()
}

#[test]
fn trees_are_built_on_the_chosen_net_only_and_nothing_else_changes() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    place(&reg, &mut c);
    let before = c.db.snapshot().design;
    let depth = c.db.history().len();
    let out = run(&reg, &mut c, "opt.buffer_trees", 1);
    let after = c.db.snapshot().design;
    // One net at the threshold, one tree, one commit.
    // The clock net is at the threshold too and is left out as a clock net.
    assert_eq!(out["nets_selected"], 2, "{out}");
    assert_eq!(out["skipped"]["clock"], 1, "{out}");
    assert_eq!(out["nets_buffered"], 1, "{out}");
    let n = out["buffers"].as_u64().unwrap();
    assert!(n > 1, "{out}");
    assert_eq!(c.db.history().len(), depth + 1, "{out}");
    // No repair round, no recovery, no second check of the rules.
    for k in ["repair", "recovery", "drc_trees", "drc_after", "legalized"] {
        assert!(out[k].is_null(), "{k}: {out}");
    }
    assert!(out["drc_before"].is_object(), "{out}");
    // Every old cell has its master, place and status: nothing is resized or moved.
    let old = before.insts.len();
    assert_eq!(rows(&before, old), rows(&after, old));
    // The new cells are the buffers of the tree, all placed and marked.
    let new: Vec<InstId> = (old..after.insts.len())
        .map(InstId::new)
        .filter(|&i| after.insts.is_alive(i))
        .collect();
    assert_eq!(new.len() as u64, n);
    // The pins of the net before: the driver and the flops.
    let d_inst = inst(&before, "d");
    let mut pts = vec![before.pin_point(PinId::new(pin_of(&before, d_inst, "X").unwrap()))];
    for i in 0..SINKS {
        let f = inst(&before, &format!("f{i}"));
        pts.push(before.pin_point(PinId::new(pin_of(&before, f, "D").unwrap())));
    }
    let pts: Vec<_> = pts.into_iter().map(Result::unwrap).collect();
    let (x0, x1) = pts
        .iter()
        .fold((i32::MAX, i32::MIN), |a, p| (a.0.min(p.x), a.1.max(p.x)));
    let (y0, y1) = pts
        .iter()
        .fold((i32::MAX, i32::MIN), |a, p| (a.0.min(p.y), a.1.max(p.y)));
    let e = inst(&after, "e");
    let we = pin_net(&after, e, "X");
    for &b in &new {
        let k = b.raw();
        assert_eq!(*after.insts.status.get(k), PlaceStatus::Placed);
        assert_eq!(after.insts.origin_of(b), InstOrigin::Repair);
        let (x, y) = (*after.insts.x.get(k), *after.insts.y.get(k));
        assert!(
            (x0..=x1).contains(&x) && (y0..=y1).contains(&y),
            "buffer {k} at ({x}, {y}) is outside ({x0}..{x1}, {y0}..{y1})"
        );
        // Not on the net of the weak driver.
        assert_ne!(pin_net(&after, b, "A"), we);
    }
    // The weak driver keeps its sinks.
    for i in 0..WEAK {
        let s = inst(&after, &format!("s{i}"));
        assert_eq!(pin_net(&after, s, "A"), we, "s{i}");
    }
}

#[test]
fn a_design_without_a_placement_is_refused_and_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    let epoch = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, "opt.buffer_trees", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0071", "{}", e.message);
    assert!(e.message.contains("has no place"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, epoch);
    let _ = emitted(&mut c);
}

/// The output and the cells of the command, for the comparison at 1 and 8 threads.
fn trees_at(dir: &Path, threads: usize) -> (Value, Vec<Row>) {
    let (reg, mut c) = start(dir, i64::try_from(threads).unwrap());
    place(&reg, &mut c);
    let out = run(&reg, &mut c, "opt.buffer_trees", threads);
    let d = c.db.snapshot().design;
    let n = d.insts.len();
    (out, rows(&d, n))
}

#[test]
fn the_trees_are_the_same_at_1_and_8_threads() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (oa, ra) = trees_at(a.path(), 1);
    let (ob, rb) = trees_at(b.path(), 8);
    assert!(oa["buffers"].as_u64().unwrap() > 1, "{oa}");
    assert_eq!(oa, ob);
    assert_eq!(ra, rb);
}

/// FNV-1a over the bytes: stable across Rust versions.
fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

/// `opt.repair_design` on the placed design: its output and every cell, pinned, so a change of
/// the shared code that alters it shows here.
#[test]
fn opt_repair_design_on_the_same_design_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    place(&reg, &mut c);
    let out = run(&reg, &mut c, "opt.repair_design", 1);
    let d = c.db.snapshot().design;
    let n = d.insts.len();
    let digest = fnv(&format!("{out}{:?}", rows(&d, n)));
    eprintln!(
        "repair_design digest {digest:#x} buffers {}",
        out["buffers"]
    );
    assert_eq!(digest, 0xb9a2_1905_9308_fbed, "{out}");
}
