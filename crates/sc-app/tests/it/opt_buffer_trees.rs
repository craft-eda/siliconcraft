//! `buffer_trees` on a placed sky130 netlist (needs `SC_SKY130_HD`): trees only on the
//! chosen nets, no resize, no repair round, each buffer inside the box of the pins of its net,
//! the trees that stay on nets below the threshold, the refusals (a cell or an I/O pin without a
//! place, the repair mode) and the same result at 1 and 8 threads.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use craft_api::knob::KnobValue;
use craft_core::geom::Point;
use craft_core::id::{InstId, NetId, PinId};
use craft_core::names::NameLookup as _;
use craft_db::{Design, InstOrigin, MasterRef, PlaceStatus};
use craft_kernel::Ctx;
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
    craft_kernel::run_at(threads, || call(reg, c, id, json!({})))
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
        .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == name)
        .unwrap()
}

fn alive(d: &Design, name: &str) -> bool {
    (0..d.insts.len()).any(|i| d.insts.is_alive(InstId::new(i)) && d.inst_name(i) == name)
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
            Some(craft_core::id::PortId::new(p)),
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
        .map(|i| d.inst_name(i).into_owned())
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
    let out = run(&reg, &mut c, "buffer_trees", 1);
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
        roots.insert(driver.map(|d| after.inst_name(d).into_owned()));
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
    let e = call(&reg, &mut c, "buffer_trees", json!({})).unwrap_err();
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
        craft_core::geom::Orient::N,
        PlaceStatus::Unplaced,
    )
    .unwrap();
    let _ = t.commit("unplace one cell");
    let epoch = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, "buffer_trees", json!({})).unwrap_err();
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
    let e = call(&reg, &mut c, "buffer_trees", json!({})).unwrap_err();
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
    let e = call(&reg, &mut c, "buffer_trees", json!({})).unwrap_err();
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
    let out = run(&reg, &mut c, "buffer_trees", 1);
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
    let out = run(&reg, &mut c, "buffer_trees", 1);
    assert_eq!(out["removal"]["trees"], 1, "{out}");
    assert!(out["buffers"].as_u64().unwrap() > 0, "{out}");
    assert!(!alive(&c.db.snapshot().design, "m"));
}

/// After the phase `design_rules` of `optimize`, `buffer_trees` loses none of its buffers.
#[test]
fn trees_after_a_repair_lose_no_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    place(&reg, &mut c);
    call(
        &reg,
        &mut c,
        "optimize",
        json!({"phases": ["design_rules"]}),
    )
    .unwrap();
    let before = marked(&c.db.snapshot().design);
    assert!(!before.is_empty());
    run(&reg, &mut c, "buffer_trees", 1);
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
    let out = run(&reg, &mut c, "buffer_trees", threads);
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
    run(&reg, &mut c, "buffer_trees", 1);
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

// `select = stage`: the nets that one stage of the largest allowed buffer cannot carry.

/// The most sinks of the fan-out nets of `fan_design`, from 2.
const FAN_MAX: usize = 30;
const B1: &str = "sky130_fd_sc_hd__buf_1";
const B16: &str = "sky130_fd_sc_hd__buf_16";

/// The nets `w<k>` for `k` in `2..=FAN_MAX`: `k` inverters behind their own `buf_2`.
fn fan_design(extra_clock: bool) -> String {
    fan_design_with(extra_clock, false)
}

/// `capture`: each inverter drives a flop, so the sinks have a required time.
fn fan_design_with(extra_clock: bool, capture: bool) -> String {
    let mut v = String::from("module top (input clk, input clk2, input a);\n");
    for k in 2..=FAN_MAX {
        writeln!(
            v,
            "  wire w{k};\n  sky130_fd_sc_hd__buf_2 d{k} (.A(a), .X(w{k}));"
        )
        .unwrap();
        for i in 0..k {
            writeln!(
                v,
                "  wire y{k}_{i};\n  {INV} s{k}_{i} (.A(w{k}), .Y(y{k}_{i}));"
            )
            .unwrap();
            if capture {
                writeln!(
                    v,
                    "  wire r{k}_{i};\n  {DFF} q{k}_{i} (.CLK(clk), .D(y{k}_{i}), .Q(r{k}_{i}));"
                )
                .unwrap();
            }
        }
    }
    if extra_clock {
        // `clk` carries many flops, `clk2` two.
        for i in 0..30 {
            writeln!(
                v,
                "  wire c{i};\n  {DFF} fa{i} (.CLK(clk), .D(a), .Q(c{i}));"
            )
            .unwrap();
        }
        for i in 0..2 {
            writeln!(
                v,
                "  wire e{i};\n  {DFF} fb{i} (.CLK(clk2), .D(a), .Q(e{i}));"
            )
            .unwrap();
        }
    }
    v.push_str("endmodule\n");
    v
}

const FAN_SDC: &str = "create_clock -name clk2 -period 10 [get_ports clk2]\n";

fn set_knob(c: &mut Ctx, k: &str, v: KnobValue) {
    c.env.knobs.insert(k.to_owned(), v);
}

fn names(l: &[&str]) -> KnobValue {
    KnobValue::List(l.iter().map(|s| (*s).to_owned()).collect())
}

/// A placed fan-out design with the allowed buffers `bufs` and the extra knobs.
fn fan(
    dir: &Path,
    threads: i64,
    extra_clock: bool,
    bufs: &[&str],
    knobs: &[(&str, KnobValue)],
) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let (reg, mut c) = setup_with(dir, &fan_design(extra_clock), THRESHOLD, FAN_SDC);
    c.env
        .knobs
        .insert("run.threads".to_owned(), KnobValue::Int(threads));
    set_knob(&mut c, "opt.buffers", names(bufs));
    for (k, v) in knobs {
        set_knob(&mut c, k, v.clone());
    }
    place(&reg, &mut c);
    (reg, c)
}

fn stage(reg: &sc_app::Registry, c: &mut Ctx, threads: usize) -> Value {
    craft_kernel::run_at(threads, || {
        call(reg, c, "buffer_trees", json!({"select": "stage"}))
    })
    .unwrap()
    .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message))
}

/// The fan-out nets (`w<k>`) that have a buffer behind them: a sink of the net hangs on a
/// buffer of the tree.
fn treed(d: &Design) -> BTreeSet<usize> {
    (2..=FAN_MAX)
        .filter(|&k| {
            (0..k).any(|i| {
                let s = inst(d, &format!("s{k}_{i}"));
                pin_net(d, s, "A")
                    .and_then(|n| driver_of(d, n))
                    .is_some_and(|b| d.inst_name(b).starts_with('g'))
            })
        })
        .collect()
}

/// The smallest `k` with a tree: the nets from there on have one, the ones below have none.
fn first_tree(d: &Design) -> usize {
    let t = treed(d);
    let lo = *t.iter().next().unwrap();
    assert_eq!(t, (lo..=FAN_MAX).collect(), "the nets with a tree");
    lo
}

/// The detour factor 1 for every net, by choice. `first_tree` needs the load of the fan-out nets
/// to grow with their sink count around the first selected net. With `buf_16` as the largest
/// buffer and the detour factors of the kit it does not on this placement: the net of 15 sinks is
/// selected and the net of 16 sinks is not. The cases that set this are about the choice of the
/// buffer and the gain of the rule, not about the wire load.
fn no_detour() -> (&'static str, KnobValue) {
    ("wire.signal_detour_by_sinks", names(&["1:1"]))
}

fn stage_note(c: &mut Ctx) -> Option<String> {
    emitted(c)
        .into_iter()
        .find(|d| d.code().as_str() == "OPT0088")
        .map(|d| d.message)
}

#[test]
fn stage_selects_a_net_just_over_one_stage_and_not_one_just_under() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = fan(dir.path(), 1, false, &[B1], &[]);
    let out = stage(&reg, &mut c, 1);
    let first = first_tree(&c.db.snapshot().design);
    assert!((3..FAN_MAX).contains(&first), "{first}");
    // The fan-out nets from `first` on, and the input net `a` with its 29 drivers.
    assert_eq!(out["nets_selected"], (FAN_MAX - first + 2), "{out}");
    assert_eq!(out["nets_buffered"], out["nets_selected"], "{out}");
    // The note names the buffer, the biggest net, its sinks, and the limit with its value.
    let note = stage_note(&mut c).expect("OPT0088");
    assert!(
        note.starts_with(&format!("{} nets", FAN_MAX - first + 2)),
        "{note}"
    );
    assert!(note.contains(B1), "{note}");
    let at = format!("`w{FAN_MAX}`: {FAN_MAX} sinks, ");
    assert!(note.contains(&at), "{note}");
    let note = note.split(&at).nth(1).unwrap().to_owned();
    // One sink's load from the biggest net: the net below the first one fits the limit the
    // note names.
    let num = |t: &str| -> f64 { t.split(' ').next().unwrap().parse().unwrap() };
    let one = num(&note) / f64::from(u32::try_from(FAN_MAX).unwrap());
    let limit = num(note.split("above the limit ").nth(1).unwrap());
    assert!(
        f64::from(u32::try_from(first - 1).unwrap()) * one <= limit * 1.000_001,
        "{note}"
    );
}

#[test]
fn a_dont_use_on_the_largest_buffer_selects_the_smaller_net_too() {
    let big = {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = fan(dir.path(), 1, false, &[B1, B16], &[no_detour()]);
        let _ = stage(&reg, &mut c, 1);
        first_tree(&c.db.snapshot().design)
    };
    let small = {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = fan(
            dir.path(),
            1,
            false,
            &[B1, B16],
            &[("synth.dont_use", names(&[B16])), no_detour()],
        );
        let out = stage(&reg, &mut c, 1);
        let note = stage_note(&mut c).unwrap();
        assert!(note.contains(B1) && !note.contains(B16), "{note}");
        assert!(out["nets_selected"].as_u64().unwrap() > 0, "{out}");
        first_tree(&c.db.snapshot().design)
    };
    assert!(small < big, "{small} {big}");
}

#[test]
fn the_effort_bound_selects_a_net_within_the_capacitance_limit() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = fan(dir.path(), 1, false, &[B16], &[no_detour()]);
    let out = stage(&reg, &mut c, 1);
    let first = first_tree(&c.db.snapshot().design);
    assert!(out["nets_selected"].as_u64().unwrap() > 0, "{out}");
    // The nets that are selected are far below the capacitance limit of a `buf_16`: raising the
    // gain of the effort bound takes the selection away.
    let dir2 = tempfile::tempdir().unwrap();
    let (reg2, mut c2) = fan(
        dir2.path(),
        1,
        false,
        &[B16],
        &[("opt.fanout_gain", KnobValue::Float(100.0)), no_detour()],
    );
    let out2 = stage(&reg2, &mut c2, 1);
    assert_eq!(out2["nets_selected"], 0, "{out2} (first tree at {first})");
    assert!(stage_note(&mut c2).is_none());
}

/// The selection and the trees with the input delay `delay` ns on `a` (clock period 10 ns).
fn at_delay(delay: f64) -> (Value, Vec<Row>) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &fan_design_with(true, true),
        THRESHOLD,
        &format!(
            "create_clock -name clk2 -period 10 [get_ports clk2]\n\
             set_input_delay {delay} -clock clk [get_ports a]\n"
        ),
    );
    set_knob(&mut c, "opt.buffers", names(&[B1]));
    // The mode that keeps the critical sinks near the root, for the threshold rule.
    set_knob(&mut c, "opt.buffer.mode", KnobValue::Str("full".into()));
    place(&reg, &mut c);
    let out = stage(&reg, &mut c, 1);
    let d = c.db.snapshot().design;
    let n = d.insts.len();
    (out, rows(&d, n))
}

#[test]
fn stage_reads_no_timing() {
    // With an input delay beyond the period the paths of the sinks have a negative slack, with none they have a positive one.
    let (a, ra) = at_delay(20.0);
    let (b, rb) = at_delay(0.0);
    assert!(a["nets_selected"].as_u64().unwrap() > 1, "{a}");
    assert_eq!(a, b);
    assert_eq!(ra, rb);
}

#[test]
fn a_selected_net_has_at_least_two_buffers_at_the_leaf_level() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = fan(dir.path(), 1, false, &[B1], &[]);
    let _ = stage(&reg, &mut c, 1);
    let d = c.db.snapshot().design;
    let first = first_tree(&d);
    for k in first..=FAN_MAX {
        let leaf: BTreeSet<_> = (0..k)
            .filter_map(|i| {
                let n = pin_net(&d, inst(&d, &format!("s{k}_{i}")), "A")?;
                driver_of(&d, n)
            })
            .collect();
        assert!(leaf.len() >= 2, "net w{k}: {} leaf buffers", leaf.len());
    }
    // A net below the first one is as it was: its sinks hang on the driver.
    let below = inst(&d, &format!("s{}_0", first - 1));
    let n = pin_net(&d, below, "A").unwrap();
    assert_eq!(
        d.inst_name(driver_of(&d, n).unwrap().raw()),
        format!("d{}", first - 1)
    );
}

#[test]
fn skips_count_only_selected_nets() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = fan(dir.path(), 1, true, &[B1], &[]);
    let out = stage(&reg, &mut c, 1);
    // `clk` with 30 flops is over one stage and a clock net; `clk2` with two is neither selected
    // nor skipped.
    assert_eq!(out["skipped"]["clock"], 1, "{out}");
    // The selected nets are the trees and the skipped clock net, and nothing else.
    assert_eq!(
        out["nets_selected"].as_u64().unwrap(),
        out["nets_buffered"].as_u64().unwrap() + 1,
        "{out}"
    );
}

#[test]
fn stage_is_the_same_at_1_and_8_threads() {
    let run_at = |threads: usize| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = fan(
            dir.path(),
            i64::try_from(threads).unwrap(),
            true,
            &[B1],
            &[],
        );
        let out = stage(&reg, &mut c, threads);
        let note = stage_note(&mut c);
        let d = c.db.snapshot().design;
        let n = d.insts.len();
        (out, note, rows(&d, n))
    };
    let a = run_at(1);
    let b = run_at(8);
    assert!(a.0["nets_buffered"].as_u64().unwrap() > 1, "{}", a.0);
    assert_eq!(a, b);
}

// The pass `logical_trees`: the trees before any placement.

fn logical(reg: &sc_app::Registry, c: &mut Ctx, threads: usize) -> Value {
    run(reg, c, "logical_trees", threads)
}

#[test]
fn logical_trees_need_no_placement_and_place_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    set_knob(&mut c, "opt.buffers", names(&[B1]));
    let before = c.db.snapshot().design;
    let depth = c.db.history().len();
    let out = logical(&reg, &mut c, 1);
    let after = c.db.snapshot().design;
    assert!(out["nets_buffered"].as_u64().unwrap() >= 4, "{out}");
    assert_eq!(c.db.history().len(), depth + 1, "{out}");
    // Old cells are as they were, the new ones are marked and have no place.
    let old = before.insts.len();
    assert_eq!(rows(&before, old), rows(&after, old));
    let new: Vec<InstId> = (old..after.insts.len())
        .map(InstId::new)
        .filter(|&i| after.insts.is_alive(i))
        .collect();
    assert_eq!(new.len() as u64, out["buffers"].as_u64().unwrap());
    for &b in &new {
        assert_eq!(*after.insts.status.get(b.raw()), PlaceStatus::Unplaced);
        assert_eq!(after.insts.origin_of(b), InstOrigin::Repair);
    }
    // The placement facts are gone: a placed step refuses the design.
    assert!(call(&reg, &mut c, "buffer_trees", json!({})).is_err());
}

#[test]
fn logical_trees_put_every_sink_at_the_driver() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    set_knob(&mut c, "opt.buffers", names(&[B1]));
    let _ = emitted(&mut c);
    let out = logical(&reg, &mut c, 1);
    let codes: Vec<String> = emitted(&mut c)
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    // The note of the logical topology and the note of the stage rule.
    assert!(codes.contains(&"OPT0015".to_owned()), "{codes:?}");
    assert!(codes.contains(&"OPT0088".to_owned()), "{codes:?}");
    // The loads are pin capacitances: what is left on a root is within one stage of the buffer.
    let root = out["max_root_load_ff"].as_f64().unwrap();
    assert!(root > 0.0 && root < 30.0, "{out}");
}

#[test]
fn logical_trees_are_taken_out_by_remove_buffers() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    set_knob(&mut c, "opt.buffers", names(&[B1]));
    let before = c.db.snapshot().design;
    let out = logical(&reg, &mut c, 1);
    assert!(out["buffers"].as_u64().unwrap() > 0, "{out}");
    let _ = call(&reg, &mut c, "remove_buffers", json!({})).unwrap();
    let after = c.db.snapshot().design;
    let old = before.insts.len();
    assert_eq!(rows(&before, old), rows(&after, old));
    // Every sink is on the net of its driver again.
    for k in 0..SINKS.len() {
        let s = inst(&after, &format!("f{k}_0"));
        let d = driver_of(&after, pin_net(&after, s, "D").unwrap()).unwrap();
        assert_eq!(after.inst_name(d), format!("d{k}"));
    }
    assert!(marked(&after).is_empty());
}

#[test]
fn logical_trees_are_the_same_at_1_and_8_threads() {
    let at = |threads: usize| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = start(dir.path(), i64::try_from(threads).unwrap());
        set_knob(&mut c, "opt.buffers", names(&[B1]));
        let out = logical(&reg, &mut c, threads);
        let note = stage_note(&mut c);
        let d = c.db.snapshot().design;
        let n = d.insts.len();
        (out, note, rows(&d, n))
    };
    let a = at(1);
    let b = at(8);
    assert!(a.0["nets_buffered"].as_u64().unwrap() >= 4, "{}", a.0);
    assert_eq!(a, b);
}

#[test]
fn a_selected_net_roots_meet_the_limits_of_a_weak_driver_too() {
    let dir = tempfile::tempdir().unwrap();
    // The driver of `w30` may drive 6 fF only, less than one stage of the buffer.
    let (reg, mut c) = setup_with(
        dir.path(),
        &fan_design(false),
        THRESHOLD,
        &format!("{FAN_SDC}set_max_capacitance 0.006 [get_pins d30/X]\n"),
    );
    set_knob(&mut c, "opt.buffers", names(&[B1]));
    place(&reg, &mut c);
    assert!(cap_violations(&reg, &mut c).contains("w30"));
    let out = stage(&reg, &mut c, 1);
    assert!(out["nets_buffered"].as_u64().unwrap() > 0, "{out}");
    // The root net respects the limit of its driver after the trees.
    let v = cap_violations(&reg, &mut c);
    assert!(!v.contains("w30"), "{v:?}");
}

#[test]
fn an_output_port_with_a_load_makes_its_net_selected() {
    let dir = tempfile::tempdir().unwrap();
    let verilog = format!(
        "module top (input clk, input a, output z);\n  {BUF} d (.A(a), .X(z));\n  \
         wire y;\n  {INV} s (.A(z), .Y(y));\nendmodule\n"
    );
    let (reg, mut c) = setup_with(
        dir.path(),
        &verilog,
        THRESHOLD,
        "set_load 0.05 [get_ports z]\n",
    );
    set_knob(&mut c, "opt.buffers", names(&[B1]));
    place(&reg, &mut c);
    // One pin and one port: two load terminals, 50 fF on the port.
    let out = stage(&reg, &mut c, 1);
    assert_eq!(out["nets_selected"], 1, "{out}");
    let note = stage_note(&mut c).expect("OPT0088");
    assert!(note.contains("`z`: 2 sinks, 52."), "{note}");
}

#[test]
fn the_note_lists_the_nets_by_load_in_ff() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = fan(dir.path(), 1, false, &[B1], &[]);
    let _ = stage(&reg, &mut c, 1);
    let note = stage_note(&mut c).unwrap();
    let loads: Vec<f64> = note
        .split(" sinks, ")
        .skip(1)
        .map(|t| t.split(" fF").next().unwrap().parse().unwrap())
        .collect();
    assert_eq!(loads.len(), 10, "{note}");
    assert!(loads.windows(2).all(|w| w[0] >= w[1]), "{loads:?}");
}

/// `m` is marked, `wk` is over the design's capacitance limit `limit_pf` (pF) on `object`, and the net `m` restores has `n`
/// sinks. `stage` takes the tree out only when one stage of `buf_1` cannot carry that net.
fn marked_stage(n: usize, limit_pf: &str, object: &str) -> (Value, bool) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &marked_design(n),
        THRESHOLD,
        &format!("set_max_capacitance {limit_pf} {object}\n"),
    );
    set_knob(&mut c, "opt.buffers", names(&[B1]));
    let m = inst(&c.db.snapshot().design, "m");
    let mut t = c.db.begin();
    t.set_inst_origin(m, InstOrigin::Repair).unwrap();
    let _ = t.commit("mark m");
    place(&reg, &mut c);
    assert!(cap_violations(&reg, &mut c).contains("wk"));
    let out = stage(&reg, &mut c, 1);
    (out, alive(&c.db.snapshot().design, "m"))
}

#[test]
fn a_marked_tree_is_removed_when_the_stage_rule_selects_its_net() {
    let (out, m_alive) = marked_stage(100, "0.03", "[current_design]");
    assert_eq!(out["removal"]["trees"], 1, "{out}");
    assert!(!m_alive);
    assert!(out["buffers"].as_u64().unwrap() > 0, "{out}");
}

#[test]
fn a_marked_tree_stays_when_the_stage_rule_does_not_select_its_net() {
    // Two sinks fit one stage, though `m` is over its own limit of 1 fF: nothing would rebuild
    // the net, so the tree stays.
    let (out, m_alive) = marked_stage(2, "0.001", "[get_pins m/X]");
    assert_eq!(out["removal"]["trees"], 0, "{out}");
    assert_eq!(out["buffers"], 0, "{out}");
    assert!(m_alive);
}

#[test]
fn logical_trees_ignore_the_mode_and_the_topology_with_a_note() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    set_knob(&mut c, "opt.buffers", names(&[B1]));
    // Unset: no note of an ignored knob and no topology in the note of the logical trees.
    let _ = emitted(&mut c);
    let _ = logical(&reg, &mut c, 1);
    let notes = emitted(&mut c);
    assert!(notes.iter().all(|d| d.code().as_str() != "OPT0089"));
    let l = notes
        .iter()
        .find(|d| d.code().as_str() == "OPT0015")
        .unwrap();
    assert!(!l.message.contains("topology"), "{}", l.message);
    // Set to other values: they are ignored, named, and the command runs (no `OPT0072`).
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    set_knob(&mut c, "opt.buffers", names(&[B1]));
    set_knob(&mut c, "opt.buffer.mode", KnobValue::Str("drc".into()));
    set_knob(
        &mut c,
        "opt.buffer.topology",
        KnobValue::Str("logical".into()),
    );
    let _ = emitted(&mut c);
    let out = logical(&reg, &mut c, 1);
    assert!(out["buffers"].as_u64().unwrap() > 0, "{out}");
    let notes = emitted(&mut c);
    let n = notes
        .iter()
        .find(|d| d.code().as_str() == "OPT0089")
        .expect("OPT0089");
    assert!(
        n.message.contains("opt.buffer.mode = drc")
            && n.message.contains("opt.buffer.topology = logical"),
        "{}",
        n.message
    );
    assert!(notes.iter().all(|d| d.code().as_str() != "OPT0072"));
}

/// A flow that runs the phase `trees` of `optimize` alone gives a net a tree: the phase reports
/// its progress in nets, which the command has to list (a debug build refuses a progress name
/// that its metadata does not carry).
#[test]
fn a_flow_runs_the_phase_trees_of_optimize_alone() {
    use super::upf::{diagnostics, output, run, sclib, step};
    let dir = tempfile::tempdir().unwrap();
    let mut v = String::from("module top (input clk, input a);\n");
    writeln!(v, "  wire w;\n  {BUF} d (.A(a), .X(w));").unwrap();
    for i in 0..200 {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    let (vf, sf) = (dir.path().join("t.v"), dir.path().join("t.sdc"));
    std::fs::write(&vf, v).unwrap();
    std::fs::write(
        &sf,
        "create_clock -name clk -period 10 [get_ports clk]\n\
         set_input_delay 1 -clock clk [get_ports a]\n\
         set_input_transition 0.02 [get_ports a]\n",
    )
    .unwrap();
    let mut text = String::from(
        "[knobs]\n\"timing.hfn.threshold\" = 150\n\"synth.wire.site\" = [\"unithd\"]\n\
         \"synth.wire.io_layers_horizontal\" = [\"met3\"]\n\
         \"synth.wire.io_layers_vertical\" = [\"met2\"]\n\n",
    );
    for (path, command, params) in [
        (
            "load",
            "lib.load",
            json!({"corner": "tt", "sclib": [sclib()]}),
        ),
        ("netlist", "io.read_verilog", json!({"files": [vf]})),
        ("constraints", "io.read_sdc", json!({"files": [sf]})),
        (
            "floorplan",
            "floorplan.init",
            json!({"utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0,
                   "site": "unithd", "io_layers_horizontal": ["met3"],
                   "io_layers_vertical": ["met2"], "pins": "even"}),
        ),
        ("global", "place.global", json!({"init": "center"})),
        (
            "trees",
            "optimize",
            json!({"phases": ["trees"], "trees_select": "threshold"}),
        ),
    ] {
        text.push_str(&step(path, command, &params));
    }
    let (_, r, sink) = run(&text);
    assert!(r.ok, "{:?}", diagnostics(&sink));
    let out = output(&r, "trees");
    assert_eq!(out["phases"][0]["phase"], "trees", "{out}");
    assert!(
        out["phases"][0]["trees"]["nets_buffered"].as_u64().unwrap() >= 1,
        "{out}"
    );
}

/// `d` drives the output port `z` and `n` inverters.
fn port_fan(n: usize) -> String {
    let mut v = String::from("module top (input clk, input a, input b, input p, output z);\n");
    writeln!(v, "  {BUF} d (.A(a), .X(z));").unwrap();
    for i in 0..n {
        writeln!(v, "  wire y{i};\n  {INV} s{i} (.A(z), .Y(y{i}));").unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// The net of the port `z` and the instance that drives it.
fn port_net(d: &Design) -> (NetId, String) {
    let p = (0..d.ports.len())
        .map(craft_core::id::PortId::new)
        .find(|&p| d.ports.is_alive(p) && d.name(*d.ports.name.get(p.raw())) == "z")
        .unwrap();
    let net = d.ports.net_of(p).unwrap();
    let drv = driver_of(d, net).map_or_else(String::new, |i| d.inst_name(i).to_string());
    (net, drv)
}

#[test]
fn a_port_load_above_every_buffer_limit_is_noted_and_goes_behind_the_largest_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &port_fan(2),
        THRESHOLD,
        "set_output_delay 0.0 -clock clk [get_ports z]\nset_load 50.0 [get_ports z]\n",
    );
    place(&reg, &mut c);
    let _ = emitted(&mut c);
    let out = stage(&reg, &mut c, 1);
    assert!(out["nets_buffered"].as_u64().unwrap() >= 1, "{out}");
    let notes = emitted(&mut c);
    let n = notes
        .iter()
        .find(|d| d.code().as_str() == "OPT0110")
        .unwrap_or_else(|| panic!("{notes:?}"));
    assert!(
        n.message.contains("net `z`") && n.message.contains("50000"),
        "{}",
        n.message
    );
    // The port keeps the net of its name and a buffer of the tree drives it.
    let (_, drv) = port_net(&c.db.snapshot().design);
    assert_ne!(drv, "d");
}

#[test]
fn the_trial_and_the_logical_trees_leave_an_output_port_on_its_net() {
    // `buffer` (the trial placement) and `logical_trees` have no committed placement: the port
    // stays on its net, driven by its own driver, while the tree is built behind it.
    for pass in ["buffer", "logical_trees"] {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = setup_with(
            dir.path(),
            &port_fan(200),
            THRESHOLD,
            "set_output_delay 0.0 -clock clk [get_ports z]\nset_load 0.5 [get_ports z]\n",
        );
        set_knob(&mut c, "opt.buffers", names(&[B1]));
        let before = port_net(&c.db.snapshot().design);
        assert_eq!(before.1, "d");
        let out = run(&reg, &mut c, pass, 1);
        assert!(out["nets_buffered"].as_u64().unwrap() >= 1, "{pass}: {out}");
        let after = port_net(&c.db.snapshot().design);
        assert_eq!(before, after, "{pass}: the port moved: {out}");
    }
}
