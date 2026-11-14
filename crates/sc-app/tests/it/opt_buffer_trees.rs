//! `opt.buffer_trees` on a placed sky130 netlist (needs `SC_SKY130_HD`): trees only on the
//! chosen nets, no resize, no repair round, each buffer inside the box of the pins of its net,
//! the trees that stay on nets below the threshold, the refusals (a cell or an I/O pin without a
//! place, the repair mode), the same result at 1 and 8 threads, and the output of
//! `opt.repair_design` on the same design pinned.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use sc_api::knob::KnobValue;
use sc_core::geom::Point;
use sc_core::id::{InstId, NetId, PinId};
use sc_core::names::NameLookup as _;
use sc_db::{Design, InstOrigin, MasterRef, PlaceStatus};
use sc_kernel::Ctx;
use serde_json::{Value, json};

use super::opt_buffer::{BUF, INV, setup_with};
use super::synth_check::{call, emitted};

const DFF: &str = "sky130_fd_sc_hd__dfxtp_1";
/// The flops behind the drivers `d0`, `d1` and `d2`: three nets of different sizes, each beyond
/// one stage of the largest buffer.
const SINKS: [usize; 3] = [400, 250, 180];
/// The inverters that the input port `p` drives directly: a fourth net at the threshold, driven
/// by a port.
const PORT_SINKS: usize = 200;
/// The inverters behind `e`, a `buf_1`: over its capacitance limit, below the threshold.
const WEAK: usize = 130;
const THRESHOLD: i64 = 150;
const SDC: &str = "set_input_delay 1 -clock clk [get_ports {a b p}]\n\
                   set_input_transition 0.02 [get_ports {a b p}]\n";

fn design() -> String {
    let mut v = String::from("module top (input clk, input a, input b, input p);\n");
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
    for i in 0..PORT_SINKS {
        writeln!(v, "  wire z{i};\n  {INV} r{i} (.A(p), .Y(z{i}));").unwrap();
    }
    writeln!(v, "  wire wb;\n  {BUF} e (.A(b), .X(wb));").unwrap();
    for i in 0..WEAK {
        writeln!(v, "  wire y{i};\n  {INV} s{i} (.A(wb), .Y(y{i}));").unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// `m` (a `buf_1` marked as inserted by a repair step) between `e` and `n` inverters: its net
/// is below the threshold of the tests and over the capacitance limit of `m`.
fn marked_design(n: usize) -> String {
    let mut v =
        String::from("module top (input clk, input a, input b, input p);\n  wire wb, wk;\n");
    writeln!(v, "  {BUF} e (.A(b), .X(wb));\n  {BUF} m (.A(wb), .X(wk));").unwrap();
    for i in 0..n {
        writeln!(v, "  wire y{i};\n  {INV} s{i} (.A(wk), .Y(y{i}));").unwrap();
    }
    v.push_str("endmodule\n");
    v
}

fn start_with(
    dir: &Path,
    threads: i64,
    verilog: &str,
    threshold: i64,
) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let (reg, mut c) = setup_with(dir, verilog, threshold, SDC);
    c.env
        .knobs
        .insert("run.threads".to_owned(), KnobValue::Int(threads));
    (reg, c)
}

fn start(dir: &Path, threads: i64) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    start_with(dir, threads, &design(), THRESHOLD)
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

/// The nets with a capacitance violation, by name, on the placement as the repair sees it.
fn cap_violations(reg: &sc_app::Registry, c: &mut Ctx) -> BTreeSet<String> {
    for (k, v) in [
        ("timing.delay_calc", "correlate"),
        ("timing.wire", "steiner"),
    ] {
        c.env
            .knobs
            .insert(k.to_owned(), KnobValue::Str(v.to_owned()));
    }
    let out = call(reg, c, "timing.drc", json!({"nets": "all"})).unwrap();
    let _ = emitted(c);
    out["violations"]
        .as_array()
        .unwrap_or_else(|| panic!("{out}"))
        .iter()
        .filter(|v| v["class"] == "capacitance")
        .map(|v| v["net"].as_str().unwrap().to_owned())
        .collect()
}

fn inst(d: &Design, name: &str) -> InstId {
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == name)
        .unwrap()
}

fn alive(d: &Design, name: &str) -> bool {
    (0..d.insts.len())
        .any(|i| d.insts.is_alive(InstId::new(i)) && d.name(*d.insts.name.get(i)) == name)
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

/// The instance whose `X` pin drives `net`, `None` for a net driven by a port.
fn driver_of(d: &Design, net: NetId) -> Option<InstId> {
    (0..d.pins.len())
        .find(|&p| {
            *d.pins.alive.get(p)
                && *d.pins.net.get(p) == Some(net)
                && **d.names.get(d.pins.port.get(p).raw()) == *"X"
        })
        .map(|p| *d.pins.inst.get(p))
}

/// The points of every pin on the net that `driver` (an instance name, or the port `p`) drives
/// in `d`, and of the port pin for the port.
fn net_points(d: &Design, driver: Option<InstId>) -> Vec<Point> {
    let (net, port) = if let Some(i) = driver {
        (pin_net(d, i, "X").unwrap(), None)
    } else {
        let p = (0..d.ports.len())
            .find(|&p| d.name(*d.ports.name.get(p)) == "p")
            .unwrap();
        let a = inst(d, "r0");
        (
            pin_net(d, a, "A").unwrap(),
            Some(sc_core::id::PortId::new(p)),
        )
    };
    let mut pts: Vec<Point> = (0..d.pins.len())
        .filter(|&p| *d.pins.alive.get(p) && *d.pins.net.get(p) == Some(net))
        .filter_map(|p| d.pin_point(PinId::new(p)).ok())
        .collect();
    if let Some(p) = port {
        pts.push(d.port_point(p).unwrap());
    }
    pts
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

fn marked(d: &Design) -> BTreeSet<String> {
    (0..d.insts.len())
        .map(InstId::new)
        .filter(|&i| d.insts.is_alive(i) && d.insts.origin_of(i) == InstOrigin::Repair)
        .map(|i| d.name(*d.insts.name.get(i.raw())).to_owned())
        .collect()
}

#[test]
fn trees_are_built_on_the_chosen_nets_only_and_nothing_else_changes() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    place(&reg, &mut c);
    // The weak driver is over its capacitance limit before the step, and below the threshold.
    let before_cap = cap_violations(&reg, &mut c);
    assert!(before_cap.contains("wb"), "{before_cap:?}");
    let before = c.db.snapshot().design;
    let depth = c.db.history().len();
    let out = run(&reg, &mut c, "opt.buffer_trees", 1);
    let after = c.db.snapshot().design;
    // Four nets at the threshold and the clock net, which is left out as a clock net.
    assert_eq!(out["nets_selected"], 5, "{out}");
    assert_eq!(out["skipped"]["clock"], 1, "{out}");
    assert_eq!(out["nets_buffered"], 4, "{out}");
    let n = out["buffers"].as_u64().unwrap();
    assert!(n > 4, "{out}");
    assert_eq!(c.db.history().len(), depth + 1, "{out}");
    // No repair round, no recovery, no second check of the rules.
    for k in ["repair", "recovery", "drc_trees", "drc_after", "legalized"] {
        assert!(out[k].is_null(), "{k}: {out}");
    }
    assert!(out["drc_before"].is_object(), "{out}");
    // Every old cell has its master, place and status: nothing is resized or moved.
    let old = before.insts.len();
    assert_eq!(rows(&before, old), rows(&after, old));
    // The new cells are the buffers of the trees, all placed and marked.
    let new: Vec<InstId> = (old..after.insts.len())
        .map(InstId::new)
        .filter(|&i| after.insts.is_alive(i))
        .collect();
    assert_eq!(new.len() as u64, n);
    let libs = after.libs.as_deref().unwrap();
    let mut roots = BTreeSet::new();
    for &b in &new {
        let k = b.raw();
        assert_eq!(*after.insts.status.get(k), PlaceStatus::Placed);
        assert_eq!(after.insts.origin_of(b), InstOrigin::Repair);
        // Up the tree to the cell or the port that drives it.
        let mut at = b;
        let driver = loop {
            let up = pin_net(&after, at, "A").unwrap();
            match driver_of(&after, up) {
                Some(d) if d.raw() >= old => at = d,
                other => break other,
            }
        };
        roots.insert(driver.map(|d| after.name(*after.insts.name.get(d.raw())).to_owned()));
        // The middle of the cell is inside the box of the pins of the net it buffers.
        let pts = net_points(&before, driver);
        let (x0, x1) = pts
            .iter()
            .fold((i32::MAX, i32::MIN), |a, p| (a.0.min(p.x), a.1.max(p.x)));
        let (ya, yb) = pts
            .iter()
            .fold((i32::MAX, i32::MIN), |a, p| (a.0.min(p.y), a.1.max(p.y)));
        let MasterRef::LibCell(cell) = *after.insts.master.get(k) else {
            panic!("not a cell")
        };
        let size = libs.master(cell).size;
        let (cx, cy) = (
            *after.insts.x.get(k) + size.x / 2,
            *after.insts.y.get(k) + size.y / 2,
        );
        assert!(
            (x0..=x1).contains(&cx) && (ya..=yb).contains(&cy),
            "buffer {k} centred at ({cx}, {cy}) is outside ({x0}..{x1}, {ya}..{yb})"
        );
    }
    // One tree per chosen net; the weak driver and its sinks are as they were.
    assert_eq!(roots.len(), 4, "{roots:?}");
    let we = pin_net(&after, inst(&after, "e"), "X");
    assert_eq!(pin_net(&before, inst(&before, "e"), "X"), we);
    for i in 0..WEAK {
        let s = inst(&after, &format!("s{i}"));
        assert_eq!(pin_net(&after, s, "A"), we, "s{i}");
    }
    assert!(!marked(&after).iter().any(|m| m.starts_with('s')));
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

#[test]
fn a_partly_placed_design_is_refused_and_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    place(&reg, &mut c);
    let f = inst(&c.db.snapshot().design, "f1_7");
    let mut t = c.db.begin();
    t.place(
        f,
        Point { x: 0, y: 0 },
        sc_core::geom::Orient::N,
        PlaceStatus::Unplaced,
    )
    .unwrap();
    let _ = t.commit("unplace one cell");
    let epoch = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, "opt.buffer_trees", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0071", "{}", e.message);
    assert!(e.message.contains("f1_7"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, epoch);
    let _ = emitted(&mut c);
}

#[test]
fn a_connected_port_without_an_io_pin_is_refused_and_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    place(&reg, &mut c);
    call(
        &reg,
        &mut c,
        "floorplan.remove_pins",
        json!({"status": "all"}),
    )
    .unwrap();
    let epoch = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, "opt.buffer_trees", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0073", "{}", e.message);
    assert!(e.message.contains("has no placed I/O pin"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, epoch);
    let _ = emitted(&mut c);
}

#[test]
fn the_repair_mode_is_refused_and_nothing_changes() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    place(&reg, &mut c);
    c.env.knobs.insert(
        "opt.buffer.mode".to_owned(),
        KnobValue::Str("drc".to_owned()),
    );
    let epoch = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, "opt.buffer_trees", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0072", "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, epoch);
    let _ = emitted(&mut c);
}

/// A marked buffer on a net that violates and is below the threshold stays: no repair round
/// follows to put it back.
#[test]
fn a_marked_buffer_on_a_net_below_the_threshold_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_with(dir.path(), 1, &marked_design(100), THRESHOLD);
    let m = inst(&c.db.snapshot().design, "m");
    let mut t = c.db.begin();
    t.set_inst_origin(m, InstOrigin::Repair).unwrap();
    let _ = t.commit("mark m");
    place(&reg, &mut c);
    assert!(cap_violations(&reg, &mut c).contains("wk"));
    let epoch = c.db.snapshot().epoch;
    let out = run(&reg, &mut c, "opt.buffer_trees", 1);
    assert_eq!(out["buffers"], 0, "{out}");
    assert!(out["removal"]["trees"] == 0, "{out}");
    assert!(alive(&c.db.snapshot().design, "m"));
    assert_eq!(c.db.snapshot().epoch, epoch, "{out}");
}

/// The same tree on a net that, joined again, is at the threshold goes, and the net gets a new
/// tree.
#[test]
fn a_marked_tree_whose_net_is_at_the_threshold_is_rebuilt() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_with(dir.path(), 1, &marked_design(100), 90);
    let m = inst(&c.db.snapshot().design, "m");
    let mut t = c.db.begin();
    t.set_inst_origin(m, InstOrigin::Repair).unwrap();
    let _ = t.commit("mark m");
    place(&reg, &mut c);
    let out = run(&reg, &mut c, "opt.buffer_trees", 1);
    assert_eq!(out["removal"]["trees"], 1, "{out}");
    assert!(out["buffers"].as_u64().unwrap() > 0, "{out}");
    assert!(!alive(&c.db.snapshot().design, "m"));
}

/// After `opt.repair_design`, `opt.buffer_trees` loses none of its buffers.
#[test]
fn trees_after_a_repair_lose_no_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    place(&reg, &mut c);
    run(&reg, &mut c, "opt.repair_design", 1);
    let before = marked(&c.db.snapshot().design);
    assert!(!before.is_empty());
    run(&reg, &mut c, "opt.buffer_trees", 1);
    let after = marked(&c.db.snapshot().design);
    assert!(
        before.is_subset(&after),
        "lost: {:?}",
        before.difference(&after)
    );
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
    assert_eq!(oa["nets_buffered"], 4, "{oa}");
    assert_eq!(oa, ob);
    assert_eq!(ra, rb);
}

/// FNV-1a over the bytes: stable across Rust versions.
fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

/// `opt.repair_design` on a placed design: the number of buffers, nets and violations left, so a
/// change of the shared code that alters the repair shows here. The positions are not pinned,
/// so a change of the global placement does not fail it.
#[test]
fn opt_repair_design_on_the_same_design_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    place(&reg, &mut c);
    let out = run(&reg, &mut c, "opt.repair_design", 1);
    let keep = json!({
        "nets_selected": out["nets_selected"], "nets_buffered": out["nets_buffered"],
        "buffers": out["buffers"], "by_cell": out["by_cell"], "max_levels": out["max_levels"],
        "drc_before": out["drc_before"], "drc_after": out["drc_after"],
        "recovery": out["recovery"], "rounds": out["repair"]["rounds"].as_array().map(Vec::len),
    });
    let digest = fnv(&keep.to_string());
    eprintln!("repair_design digest {digest:#x} {keep}");
    assert_eq!(digest, 0x58a1_94dc_f83b_4e58, "{keep}");
}

/// The new buffers are placed but not on sites: `place.check` in report mode says so, and the
/// legaliser puts them on sites, after which the placement is legal.
#[test]
fn the_new_buffers_are_off_sites_until_the_legaliser_places_them() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    place(&reg, &mut c);
    let before = call(&reg, &mut c, "place.check", json!({"require": "report"})).unwrap();
    let count = |v: &Value, code: &str| {
        v["violations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["code"] == code)
            .map_or(0, |x| x["count"].as_u64().unwrap())
    };
    run(&reg, &mut c, "opt.buffer_trees", 1);
    let after = call(&reg, &mut c, "place.check", json!({"require": "report"})).unwrap();
    // Off the sites: more than before, by at least one per buffer that is not on a site.
    assert!(
        count(&after, "PLC0103") > count(&before, "PLC0103"),
        "{before} {after}"
    );
    let _ = emitted(&mut c);
    call(&reg, &mut c, "place.legalize", json!({"scope": "all"})).unwrap();
    call(&reg, &mut c, "place.check", json!({"require": "legal"})).unwrap();
}
