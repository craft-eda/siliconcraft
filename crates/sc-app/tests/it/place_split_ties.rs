//! `place.split_ties` on a legal sky130 placement (needs `SC_SKY130_HD`): a tie cell that
//! drives flops far apart becomes one tie cell per flop, each next to its flop, and the placement
//! stays legal; a tie cell with one load is left alone; the result is the same at 1 and 8
//! threads.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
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
use super::synth_check::{call, ctx, registry};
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
        .find(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == name)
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
    let net: NetId = t.add_net("tie_shared_net", top).unwrap();
    let i = t
        .add_inst("tie_shared", top, MasterRef::LibCell(cell))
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
        .map(|i| d.name(*d.insts.name.get(i.raw())).to_owned())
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
        let name = d.name(*d.insts.name.get(t.raw())).to_owned();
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

/// On a design with no placed instance a shared tie cell is split by load and the new cells of
/// instances stay unplaced for global placement; a port with a placed I/O pin gets a placed tie.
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
        let net: NetId = t.add_net("tie_shared_net", top).unwrap();
        let i = t
            .add_inst("tie_shared", top, MasterRef::LibCell(cell))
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
    // Only the port tie is placed: the port has an I/O pin.
    assert_eq!(out["placed"]["cells"], 1, "{out}");
    let snap = c.db.snapshot();
    let d = &snap.design;
    for (name, status) in [
        ("tie_split_0", PlaceStatus::Unplaced),
        ("tie_split_1", PlaceStatus::Unplaced),
        ("tie_split_2", PlaceStatus::Placed),
    ] {
        let i = find(d, name);
        assert_eq!(*d.insts.status.get(i.raw()), status, "{name}");
    }
    assert!(d.ports.net_of(port).is_some());
}
