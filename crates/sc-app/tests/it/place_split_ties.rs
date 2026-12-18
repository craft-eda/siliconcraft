//! `place.split_ties` on a legal sky130 placement (needs `SC_SKY130_HD`): a tie cell that
//! drives flops far apart becomes one tie cell per flop, each next to its flop, and the placement
//! stays legal; a tie cell with one load is left alone; the result is the same at 1 and 8
//! threads.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::cast_possible_wrap,
    reason = "test code"
)]

use std::sync::Arc;

use sc_core::geom::{Orient, Point};
use sc_core::id::{InstId, NetId, PinId};
use sc_core::names::NameLookup;
use sc_db::{Design, MasterRef, PlaceStatus};
use sc_kernel::Ctx;
use serde_json::json;

use super::cts_build::{CELLS, flow_util, run};
use super::synth_check::{call, ctx, emitted, registry};
use super::timing_driven::generated;

const TIE: &str = "sky130_fd_sc_hd__conb_1";

fn start() -> (Arc<sc_app::Registry>, Ctx) {
    let dir = tempfile::tempdir().unwrap();
    let text = flow_util(
        dir.path(),
        &generated::verilog(1500, 742),
        &generated::sdc(2000),
        CELLS,
        "",
        0.6,
    );
    let (s, ok, _) = run(&text);
    assert!(ok);
    let reg = registry();
    let mut c = ctx(&reg, None, false);
    c.db = s.db().fork();
    (reg, c)
}

fn find(d: &Design, name: &str) -> InstId {
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == name)
        .unwrap()
}

fn at(d: &Design, i: InstId) -> Point {
    Point {
        x: *d.insts.x.get(i.raw()),
        y: *d.insts.y.get(i.raw()),
    }
}

fn dist(a: Point, b: Point) -> i64 {
    i64::from((a.x - b.x).abs()) + i64::from((a.y - b.y).abs())
}

fn flop_at(d: &Design, k: usize) -> Point {
    at(d, find(d, &format!("f{k}")))
}

fn d_pin(d: &Design, k: usize) -> PinId {
    let f = find(d, &format!("f{k}"));
    d.pins_of(f)
        .into_iter()
        .find(|p| d.name(*d.pins.port.get(p.raw())) == "D")
        .unwrap()
}

/// Flops that are far from each other: greedy farthest point over the first 150 flops.
fn far_flops(d: &Design, n: usize) -> Vec<usize> {
    let mut chosen = vec![0usize];
    while chosen.len() < n {
        let next = (0..150)
            .max_by_key(|&k| {
                chosen
                    .iter()
                    .map(|&c| dist(flop_at(d, k), flop_at(d, c)))
                    .min()
                    .unwrap()
            })
            .unwrap();
        chosen.push(next);
    }
    chosen
}

fn violations(reg: &sc_app::Registry, c: &mut Ctx) -> serde_json::Value {
    call(reg, c, "place.check", json!({"require": "report"})).unwrap()["violations"].clone()
}

/// A tie cell on a new net that drives the D pins of `flops`, legalised.
fn shared_tie(reg: &sc_app::Registry, c: &mut Ctx, flops: &[usize]) {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let cell = d.libs.as_deref().unwrap().cell(TIE).unwrap();
    let top = d.top.unwrap();
    let pins: Vec<PinId> = flops.iter().map(|&k| d_pin(d, k)).collect();
    let mut t = c.db.begin();
    let net: NetId = t.add_net(sc_db::ROOT_SCOPE, "tie_shared_net", top).unwrap();
    let i = t
        .add_inst(
            sc_db::ROOT_SCOPE,
            "tie_shared",
            top,
            MasterRef::LibCell(cell),
        )
        .unwrap();
    let hi = t.add_pin(i, "HI").unwrap();
    t.connect(hi, Some(net)).unwrap();
    for p in pins {
        t.connect(p, Some(net)).unwrap();
    }
    t.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("shared tie");
    call(reg, c, "place.legalize", json!({"scope": "illegal"})).unwrap();
    assert_eq!(violations(reg, c), json!([]));
}

/// The instance that drives the net of `pin` through its `HI` pin.
fn tie_of(d: &Design, pin: PinId) -> InstId {
    let net = d.pins.net.get(pin.raw()).unwrap();
    (0..d.pins.len())
        .filter(|&p| d.pins.is_alive(PinId::new(p)) && *d.pins.net.get(p) == Some(net))
        .find(|&p| d.name(*d.pins.port.get(p)) == "HI")
        .map(|p| *d.pins.inst.get(p))
        .unwrap()
}

fn live_ties(d: &Design) -> Vec<String> {
    let cell = d.libs.as_deref().unwrap().cell(TIE).unwrap();
    (0..d.insts.len())
        .map(InstId::new)
        .filter(|&i| {
            d.insts.is_alive(i) && *d.insts.master.get(i.raw()) == MasterRef::LibCell(cell)
        })
        .map(|i| d.inst_name(i).into_owned())
        .collect()
}

/// One tie cell that drives four flops far apart: four ties, each next to its flop, the old tie
/// deleted, the placement legal.
#[test]
fn a_shared_tie_becomes_one_tie_per_far_sink() {
    let (reg, mut c) = start();
    let flops = far_flops(&c.db.snapshot().design, 4);
    {
        let snap = c.db.snapshot();
        let d = &snap.design;
        for (i, &a) in flops.iter().enumerate() {
            for &b in &flops[..i] {
                let (pa, pb) = (flop_at(d, a), flop_at(d, b));
                assert!(dist(pa, pb) > 60_000, "{pa:?} {pb:?}");
            }
        }
    }
    shared_tie(&reg, &mut c, &flops);
    let before = live_ties(&c.db.snapshot().design).len();
    let out = call(&reg, &mut c, "place.split_ties", json!({})).unwrap();
    assert_eq!(out["nets_split"], 1, "{out}");
    assert_eq!(out["ties_added"], 4, "{out}");
    assert_eq!(out["ties_removed"], 1, "{out}");
    assert_eq!(out["pins_moved"], 4, "{out}");
    assert_eq!(violations(&reg, &mut c), json!([]));
    let snap = c.db.snapshot();
    let d = &snap.design;
    assert_eq!(live_ties(d).len(), before + 3);
    let mut seen = Vec::new();
    for &k in &flops {
        let t = tie_of(d, d_pin(d, k));
        let name = d.inst_name(t).into_owned();
        assert!(name.starts_with("tie_split_"), "{name}");
        let far = dist(at(d, t), flop_at(d, k));
        assert!(far <= 30_000, "tie {name} is {far} dbu from f{k}");
        seen.push(name);
    }
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 4);
    assert!(!live_ties(d).contains(&"tie_shared".to_owned()));
}

/// The mark: a tie cell with the keep flag (no constraint at all) is not split and not deleted;
/// its loads stay on it, and the step says so once with `OPT0090`. The same shared tie without
/// the flag is split.
#[test]
fn a_kept_tie_cell_is_not_split() {
    let (reg, mut c) = start();
    let flops = far_flops(&c.db.snapshot().design, 4);
    shared_tie(&reg, &mut c, &flops);
    super::synth_check::keep(&mut c, &["tie_shared"]);
    let _ = emitted(&mut c);
    let before = c.db.snapshot().epoch;
    let out = call(&reg, &mut c, "place.split_ties", json!({})).unwrap();
    assert_eq!(out["nets_split"], 0, "{out}");
    assert_eq!(out["nets_skipped"], 1, "one tie net, not one object: {out}");
    assert_eq!(out["ties_added"], 0, "{out}");
    assert_eq!(out["ties_removed"], 0, "{out}");
    assert_eq!(c.db.snapshot().epoch, before);
    let notes = emitted(&mut c);
    let hits: Vec<_> = notes
        .iter()
        .filter(|n| n.code().as_str() == "OPT0090")
        .collect();
    assert_eq!(hits.len(), 1, "{notes:?}");
    assert!(
        hits[0].message.contains("tie_shared"),
        "{}",
        hits[0].message
    );
    let snap = c.db.snapshot();
    let d = &snap.design;
    assert!(live_ties(d).contains(&"tie_shared".to_owned()));
    for &k in &flops {
        let t = tie_of(d, d_pin(d, k));
        assert_eq!(d.inst_name(t), "tie_shared");
    }
}

/// A tie cell with one load changes nothing, not even the epoch.
#[test]
fn a_tie_with_one_sink_is_unchanged() {
    let (reg, mut c) = start();
    shared_tie(&reg, &mut c, &[3]);
    let before = c.db.snapshot().epoch;
    let out = call(&reg, &mut c, "place.split_ties", json!({})).unwrap();
    assert_eq!(out["nets_split"], 0, "{out}");
    assert_eq!(out["ties_added"], 0, "{out}");
    assert_eq!(out["ties_removed"], 0, "{out}");
    assert_eq!(c.db.snapshot().epoch, before);
}

/// The same names and places at 1 and 8 threads.
#[test]
fn the_split_is_the_same_at_one_and_eight_threads() {
    let run_at = |threads: usize| {
        let (reg, mut c) = start();
        let flops = far_flops(&c.db.snapshot().design, 4);
        shared_tie(&reg, &mut c, &flops);
        let out = sc_kernel::run_at(threads, || {
            call(&reg, &mut c, "place.split_ties", json!({}))
        })
        .unwrap()
        .unwrap();
        let snap = c.db.snapshot();
        let d = &snap.design;
        let places: Vec<(String, Point)> = live_ties(d)
            .into_iter()
            .map(|n| {
                let p = at(d, find(d, &n));
                (n, p)
            })
            .collect();
        (out.to_string(), places)
    };
    assert_eq!(run_at(1), run_at(8));
}

/// A tie cell that drives a flop and an output port with a placed I/O pin: the port gets a tie
/// cell of its own, next to its pin.
#[test]
fn a_port_with_a_pin_gets_a_tie_next_to_the_pin() {
    let (reg, mut c) = start();
    shared_tie(&reg, &mut c, &[3, 5]);
    let (port, pin_at) = {
        let snap = c.db.snapshot();
        let d = &snap.design;
        (0..d.io_pins.len())
            .find(|&i| {
                d.io_pins.is_alive(sc_core::id::IoPinId::new(i))
                    && *d.io_pins.status.get(i) != PlaceStatus::Unplaced
                    && *d.ports.dir.get(d.io_pins.port.get(i).raw()) == sc_db::PortDir::Output
            })
            .map(|i| (*d.io_pins.port.get(i), *d.io_pins.at.get(i)))
            .unwrap()
    };
    {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let net = d.pins.net.get(d_pin(d, 3).raw()).unwrap();
        let mut t = c.db.begin();
        t.connect_port(port, Some(net)).unwrap();
        let _ = t.commit("port on tie");
    }
    let out = call(&reg, &mut c, "place.split_ties", json!({})).unwrap();
    assert_eq!(out["ties_added"], 3, "{out}");
    assert_eq!(out["ties_removed"], 1, "{out}");
    assert_eq!(violations(&reg, &mut c), json!([]));
    let snap = c.db.snapshot();
    let d = &snap.design;
    let net = d.ports.net_of(port).unwrap();
    let tie = (0..d.pins.len())
        .filter(|&p| d.pins.is_alive(PinId::new(p)) && *d.pins.net.get(p) == Some(net))
        .map(|p| *d.pins.inst.get(p))
        .next()
        .unwrap();
    let far = dist(at(d, tie), pin_at);
    assert!(far <= 40_000, "tie is {far} dbu from its pin");
}

/// On a design with no placed instance a shared tie cell is split by load and every new cell
/// stays unplaced for global placement, a port with a placed I/O pin included.
#[test]
fn an_unplaced_design_is_split_by_load_and_the_new_ties_stay_unplaced() {
    let (reg, mut c) = start();
    let port = {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let cell = d.libs.as_deref().unwrap().cell(TIE).unwrap();
        let top = d.top.unwrap();
        let pins: Vec<PinId> = [3, 5].iter().map(|&k| d_pin(d, k)).collect();
        let port = (0..d.ports.len())
            .map(sc_core::id::PortId::new)
            .find(|&p| *d.ports.dir.get(p.raw()) == sc_db::PortDir::Output)
            .unwrap();
        let mut t = c.db.begin();
        for i in 0..d.insts.len() {
            if d.insts.is_alive(InstId::new(i)) {
                t.place(
                    InstId::new(i),
                    Point { x: 0, y: 0 },
                    Orient::N,
                    PlaceStatus::Unplaced,
                )
                .unwrap();
            }
        }
        let net: NetId = t.add_net(sc_db::ROOT_SCOPE, "tie_shared_net", top).unwrap();
        let i = t
            .add_inst(
                sc_db::ROOT_SCOPE,
                "tie_shared",
                top,
                MasterRef::LibCell(cell),
            )
            .unwrap();
        let hi = t.add_pin(i, "HI").unwrap();
        t.connect(hi, Some(net)).unwrap();
        for p in pins {
            t.connect(p, Some(net)).unwrap();
        }
        t.connect_port(port, Some(net)).unwrap();
        let _ = t.commit("unplaced shared tie");
        port
    };
    let out = call(&reg, &mut c, "place.split_ties", json!({})).unwrap();
    assert_eq!(out["ties_added"], 3, "{out}");
    assert_eq!(out["ties_removed"], 1, "{out}");
    // The old tie cell is unplaced, so every new cell is: nothing is placed.
    assert!(out["placed"].is_null(), "{out}");
    let snap = c.db.snapshot();
    let d = &snap.design;
    for (name, status) in [
        ("tie_split_0", PlaceStatus::Unplaced),
        ("tie_split_1", PlaceStatus::Unplaced),
        ("tie_split_2", PlaceStatus::Unplaced),
    ] {
        let i = find(d, name);
        assert_eq!(*d.insts.status.get(i.raw()), status, "{name}");
    }
    assert!(d.ports.net_of(port).is_some());
}

/// A conb cell with `hi` flops on its HI output and `lo` flops on its LO output, legalised.
fn two_output_tie(reg: &sc_app::Registry, c: &mut Ctx, hi: &[usize], lo: &[usize]) {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let cell = d.libs.as_deref().unwrap().cell(TIE).unwrap();
    let top = d.top.unwrap();
    let hi_pins: Vec<PinId> = hi.iter().map(|&k| d_pin(d, k)).collect();
    let lo_pins: Vec<PinId> = lo.iter().map(|&k| d_pin(d, k)).collect();
    let mut t = c.db.begin();
    let i = t
        .add_inst(
            sc_db::ROOT_SCOPE,
            "tie_shared",
            top,
            MasterRef::LibCell(cell),
        )
        .unwrap();
    for (pin, name, loads) in [("HI", "tie_hi_net", hi_pins), ("LO", "tie_lo_net", lo_pins)] {
        let p = t.add_pin(i, pin).unwrap();
        let net = t.add_net(sc_db::ROOT_SCOPE, name, top).unwrap();
        t.connect(p, Some(net)).unwrap();
        for l in loads {
            t.connect(l, Some(net)).unwrap();
        }
    }
    t.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("two output tie");
    call(reg, c, "place.legalize", json!({"scope": "illegal"})).unwrap();
}

/// The name of the pin and the master of the instance that drives the net of `pin`, found by the
/// output pin names `HI` and `LO`.
fn driver_of(d: &Design, pin: PinId) -> (InstId, String) {
    let net = d.pins.net.get(pin.raw()).unwrap();
    (0..d.pins.len())
        .filter(|&p| d.pins.is_alive(PinId::new(p)) && *d.pins.net.get(p) == Some(net))
        .map(|p| (*d.pins.inst.get(p), d.name(*d.pins.port.get(p)).to_owned()))
        .find(|(_, n)| n == "HI" || n == "LO")
        .unwrap()
}

/// A cell with both outputs used: the LO output drives two flops and is split, the HI output
/// drives one flop and stays. The old cell stays with its LO pin disconnected and its empty net
/// deleted; every moved pin is driven by the same-named output of the same library cell.
#[test]
fn one_output_of_a_two_output_tie_is_split_and_the_other_stays() {
    let (reg, mut c) = start();
    two_output_tie(&reg, &mut c, &[7], &[3, 5]);
    let out = call(&reg, &mut c, "place.split_ties", json!({})).unwrap();
    assert_eq!(out["nets_split"], 1, "{out}");
    assert_eq!(out["ties_added"], 2, "{out}");
    assert_eq!(out["ties_removed"], 0, "{out}");
    assert_eq!(violations(&reg, &mut c), json!([]));
    let snap = c.db.snapshot();
    let d = &snap.design;
    let cell = d.libs.as_deref().unwrap().cell(TIE).unwrap();
    let old = find(d, "tie_shared");
    // The HI flop is still on the old cell.
    let (inst, pin) = driver_of(d, d_pin(d, 7));
    assert_eq!((inst, pin.as_str()), (old, "HI"));
    // The LO pin of the old cell is disconnected and no net named `tie_lo_net` is left.
    let lo = d
        .pins_of(old)
        .into_iter()
        .find(|p| d.name(*d.pins.port.get(p.raw())) == "LO")
        .unwrap();
    assert!(d.pins.net.get(lo.raw()).is_none());
    assert!(
        (0..d.nets.len()).all(|n| !d.nets.is_alive(NetId::new(n)) || d.net_name(n) != "tie_lo_net")
    );
    for k in [3, 5] {
        let (inst, pin) = driver_of(d, d_pin(d, k));
        assert_ne!(inst, old);
        assert_eq!(pin, "LO");
        assert_eq!(*d.insts.master.get(inst.raw()), MasterRef::LibCell(cell));
    }
}

/// A second run changes nothing, not even the epoch.
#[test]
fn a_second_run_changes_nothing() {
    let (reg, mut c) = start();
    let flops = far_flops(&c.db.snapshot().design, 3);
    shared_tie(&reg, &mut c, &flops);
    call(&reg, &mut c, "place.split_ties", json!({})).unwrap();
    let epoch = c.db.snapshot().epoch;
    let out = call(&reg, &mut c, "place.split_ties", json!({})).unwrap();
    assert_eq!(out["ties_added"], 0, "{out}");
    assert_eq!(c.db.snapshot().epoch, epoch);
}

/// Names in use are skipped: an instance `tie_split_0` and a net `tie_split_1_net` exist.
#[test]
fn names_in_use_are_skipped() {
    let (reg, mut c) = start();
    let flops = far_flops(&c.db.snapshot().design, 3);
    shared_tie(&reg, &mut c, &flops);
    {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let cell = d.libs.as_deref().unwrap().cell(TIE).unwrap();
        let top = d.top.unwrap();
        let mut t = c.db.begin();
        t.add_inst(
            sc_db::ROOT_SCOPE,
            "tie_split_0",
            top,
            MasterRef::LibCell(cell),
        )
        .unwrap();
        t.add_net(sc_db::ROOT_SCOPE, "tie_split_1_net", top)
            .unwrap();
        let _ = t.commit("clash");
    }
    call(&reg, &mut c, "place.split_ties", json!({})).unwrap();
    let snap = c.db.snapshot();
    let d = &snap.design;
    let count = |name: &str, nets: bool| -> usize {
        if nets {
            (0..d.nets.len())
                .filter(|&i| d.nets.is_alive(NetId::new(i)) && d.net_name(i) == name)
                .count()
        } else {
            (0..d.insts.len())
                .filter(|&i| d.insts.is_alive(InstId::new(i)) && d.inst_name(i) == name)
                .count()
        }
    };
    assert_eq!(count("tie_split_0", false), 1);
    assert_eq!(count("tie_split_1_net", true), 1);
    // The three new cells are `tie_split_2` to `tie_split_4`: 0 is taken, and 1 has a net clash.
    for k in [2, 3, 4] {
        assert_eq!(count(&format!("tie_split_{k}"), false), 1, "{k}");
    }
    assert_eq!(count("tie_split_1", false), 0);
}

/// A tie net that another cell also drives is left alone, with the note `APP0907`.
#[test]
fn a_net_with_another_driver_is_left_alone_with_a_note() {
    let (reg, mut c) = start();
    shared_tie(&reg, &mut c, &[3, 5]);
    {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let net = d.pins.net.get(d_pin(d, 3).raw()).unwrap();
        let q = d
            .pins_of(find(d, "f9"))
            .into_iter()
            .find(|p| d.name(*d.pins.port.get(p.raw())) == "Q")
            .unwrap();
        let mut t = c.db.begin();
        t.connect(q, Some(net)).unwrap();
        let _ = t.commit("second driver");
    }
    let _ = emitted(&mut c);
    let epoch = c.db.snapshot().epoch;
    let out = call(&reg, &mut c, "place.split_ties", json!({})).unwrap();
    assert_eq!(out["ties_added"], 0, "{out}");
    assert_eq!(out["nets_skipped"], 1, "{out}");
    assert_eq!(c.db.snapshot().epoch, epoch);
    let notes = emitted(&mut c);
    let note = notes
        .iter()
        .find(|n| n.code().as_str() == "APP0907")
        .unwrap();
    assert!(note.message.contains("drives it too"), "{}", note.message);
    assert!(note.message.contains("tie_shared_net"), "{}", note.message);
}

/// An input port on the tie net: left alone, with the note.
#[test]
fn an_input_port_on_the_net_leaves_it_alone() {
    let (reg, mut c) = start();
    shared_tie(&reg, &mut c, &[3, 5]);
    {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let net = d.pins.net.get(d_pin(d, 3).raw()).unwrap();
        let port = (0..d.ports.len())
            .map(sc_core::id::PortId::new)
            .find(|&p| *d.ports.dir.get(p.raw()) == sc_db::PortDir::Input)
            .unwrap();
        let mut t = c.db.begin();
        t.connect_port(port, Some(net)).unwrap();
        let _ = t.commit("input port");
    }
    let _ = emitted(&mut c);
    let out = call(&reg, &mut c, "place.split_ties", json!({})).unwrap();
    assert_eq!(out["ties_added"], 0, "{out}");
    let notes = emitted(&mut c);
    let note = notes
        .iter()
        .find(|n| n.code().as_str() == "APP0907")
        .unwrap();
    assert!(note.message.contains("input or bidirectional port"));
}

/// A fixed tie cell is not split.
#[test]
fn a_fixed_tie_is_left_alone() {
    let (reg, mut c) = start();
    shared_tie(&reg, &mut c, &[3, 5]);
    {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let i = find(d, "tie_shared");
        let mut t = c.db.begin();
        t.place(i, at(d, i), Orient::N, PlaceStatus::Fixed).unwrap();
        let _ = t.commit("fix");
    }
    let _ = emitted(&mut c);
    let out = call(&reg, &mut c, "place.split_ties", json!({})).unwrap();
    assert_eq!(out["ties_added"], 0, "{out}");
    let notes = emitted(&mut c);
    assert!(
        notes
            .iter()
            .any(|n| n.code().as_str() == "APP0907" && n.message.contains("fixed"))
    );
}

/// The command invalidates the facts of a placement, as the stage `ties` does.
#[test]
fn the_contract_invalidates_the_placement_facts() {
    let reg = registry();
    let m = reg.command("place.split_ties").unwrap().meta();
    for f in [
        sc_api::fact::Fact::Placed,
        sc_api::fact::Fact::Legal,
        sc_api::fact::Fact::Parasitics,
        sc_api::fact::Fact::GlobalRouted,
    ] {
        assert!(m.invalidates.contains(&f), "{f:?}");
    }
}

/// A failure while the new cells are placed (a spent budget) takes the edit back: the design is
/// the one before, and nothing is left to redo.
#[test]
fn a_failed_placement_takes_the_edit_back() {
    let (reg, mut c) = start();
    let flops = far_flops(&c.db.snapshot().design, 4);
    shared_tie(&reg, &mut c, &flops);
    let before = c.db.snapshot().design;
    let n0 = live_ties(&before).len();
    let mut budget = 1u64;
    let mut hit = false;
    loop {
        c.env.job = sc_kernel::Job::new(Some(budget));
        let epoch = c.db.snapshot().epoch;
        match call(&reg, &mut c, "place.split_ties", json!({})) {
            Ok(_) => break,
            Err(e) => {
                assert_eq!(e.code().as_str(), "KRN0002", "{}", e.message);
                assert!(
                    c.db.snapshot().design.content_eq(&before),
                    "budget {budget}"
                );
                assert!(c.db.redo().is_err(), "redo left at budget {budget}");
                hit |= c.db.snapshot().epoch != epoch;
            }
        }
        budget += budget / 2 + 1;
    }
    assert!(hit, "no budget stopped the placement after the edit");
    // The edit was kept on success.
    assert_eq!(live_ties(&c.db.snapshot().design).len(), n0 + 3);
}

/// In a flat design with a hierarchy record a split tie cell and its net are named in the scope
/// of the instance they serve; the number counts over the module.
#[test]
fn a_split_tie_is_named_in_the_scope_of_its_load() {
    let (reg, mut c) = start();
    {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let cell = d.libs.as_deref().unwrap().cell(TIE).unwrap();
        let top = d.top.unwrap();
        let flop = *d.insts.master.get(find(d, "f3").raw());
        let mut t = c.db.begin();
        for i in 0..d.insts.len() {
            if d.insts.is_alive(InstId::new(i)) {
                t.place(
                    InstId::new(i),
                    Point { x: 0, y: 0 },
                    Orient::N,
                    PlaceStatus::Unplaced,
                )
                .unwrap();
            }
        }
        let net: NetId = t.add_net(sc_db::ROOT_SCOPE, "tie_shared_net", top).unwrap();
        let tie = t
            .add_inst(
                sc_db::ROOT_SCOPE,
                "tie_shared",
                top,
                MasterRef::LibCell(cell),
            )
            .unwrap();
        let hi = t.add_pin(tie, "HI").unwrap();
        t.connect(hi, Some(net)).unwrap();
        for name in ["u_a/x/l0", r"gen\[0\]/l1"] {
            let i = t.add_inst(sc_db::ROOT_SCOPE, name, top, flop).unwrap();
            let p = t.add_pin(i, "D").unwrap();
            t.connect(p, Some(net)).unwrap();
        }
        let mut b = sc_db::hierarchy::TreeBuilder::default();
        for (path, name, parent) in [
            ("", "", u32::MAX),
            ("u_a", "u_a", 0),
            ("u_a/x", "x", 1),
            (r"gen\[0\]", r"gen\[0\]", 0),
        ] {
            let (path, name) = (b.pool.id(path), b.pool.id(name));
            let module = b.pool.id("");
            b.insts.push(sc_db::hierarchy::HInst {
                path,
                name,
                parent,
                module,
                def: module,
                before_cells: 0,
                seq: 0,
                state: sc_db::hierarchy::ScopeState::Kept,
            });
        }
        let rec = sc_db::HierRecord::default().with_tree(b.finish());
        t.set_extension(Arc::new(rec)).unwrap();
        let _ = t.commit("scoped shared tie");
    }
    let out = call(&reg, &mut c, "place.split_ties", json!({})).unwrap();
    assert_eq!(out["ties_added"], 2, "{out}");
    let snap = c.db.snapshot();
    let mut names = live_ties(&snap.design);
    names.sort();
    assert_eq!(
        names,
        [r"gen\[0\]/tie_split_1", "u_a/x/tie_split_0"],
        "{out}"
    );
}
