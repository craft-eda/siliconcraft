//! The tracer with root pin crossings: where it stops, with which parity, and which pins are
//! roots.

#![allow(
    clippy::many_single_char_names,
    reason = "short names of cells and pins in small test netlists"
)]
use craft_core::geom::{Orient, Point};
use craft_core::id::{ModuleId, NetId, PinId};
use craft_db::{Db, MasterRef, PlaceStatus, PortDir, Txn};
use sc_netlist_logic::model::Model;
use sc_netlist_logic::propagate::propagate;
use sc_netlist_logic::trace::{Kind, Roots, Traced, Tracer};

use crate::libset;

fn net(t: &mut Txn<'_>, m: ModuleId, name: &str) -> NetId {
    t.add_net(craft_db::ROOT_SCOPE, name, m).unwrap()
}

fn port(t: &mut Txn<'_>, m: ModuleId, name: &str, dir: PortDir, n: NetId) {
    let p = t.add_port(m, name, None, dir).unwrap();
    t.connect_port(p, Some(n)).unwrap();
}

/// A cell `name` of `master` in module `m`; returns the pins by name.
fn cell(
    t: &mut Txn<'_>,
    m: ModuleId,
    name: &str,
    master: &str,
    pins: &[(&str, NetId)],
) -> Vec<(String, PinId)> {
    let c = t.design().libs.as_deref().unwrap().cell(master).unwrap();
    let i = t
        .add_inst(craft_db::ROOT_SCOPE, name, m, MasterRef::LibCell(c))
        .unwrap();
    let out = pins
        .iter()
        .map(|&(p, n)| {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
            (p.to_owned(), pin)
        })
        .collect();
    t.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Unplaced)
        .unwrap();
    out
}

fn pin_of(pins: &[(String, PinId)], name: &str) -> PinId {
    pins.iter().find(|p| p.0 == name).unwrap().1
}

fn named(d: &craft_db::Design, name: &str) -> NetId {
    (0..d.nets.len())
        .map(NetId::new)
        .find(|&n| d.nets.is_alive(n) && d.net_name(n) == name)
        .unwrap()
}

/// The result of tracing `net` of the top module with `roots`.
fn trace_top(db: &Db, top: ModuleId, kind: Kind, roots: Roots, net_name: &str) -> (Traced, usize) {
    let snap = db.snapshot();
    let d = &snap.design;
    let m = Model::new(d, d.libs.as_deref().unwrap(), top).unwrap();
    let vals = propagate(&m, &[]).unwrap();
    let mut t = Tracer::new(&m, &vals, 1000).with_roots(roots);
    let r = t.trace(kind, 0, named(d, net_name)).unwrap();
    (r, t.gates.len())
}

/// `clk` -> `b` (buffer) -> `n1` -> `i` (inverter) -> `n2` -> `g` (gate) -> `gclk` -> flop `f`.
struct Chain {
    db: Db,
    top: ModuleId,
    b_y: PinId,
    i_y: PinId,
}

fn chain() -> Chain {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let (clk, en, d) = (
        net(&mut t, top, "clk"),
        net(&mut t, top, "en"),
        net(&mut t, top, "d"),
    );
    for (n, x) in [("clk", clk), ("en", en), ("d", d)] {
        port(&mut t, top, n, PortDir::Input, x);
    }
    let (n1, n2, gclk, q) = (
        net(&mut t, top, "n1"),
        net(&mut t, top, "n2"),
        net(&mut t, top, "gclk"),
        net(&mut t, top, "q"),
    );
    let b = cell(&mut t, top, "b", "buf_1", &[("A", clk), ("Y", n1)]);
    let i = cell(&mut t, top, "i", "inv_1", &[("A", n1), ("Y", n2)]);
    cell(
        &mut t,
        top,
        "g",
        "icg_1",
        &[("CLK", n2), ("GATE", en), ("GCLK", gclk)],
    );
    cell(
        &mut t,
        top,
        "f",
        "dff_1",
        &[("CLK", gclk), ("D", d), ("Q", q)],
    );
    let (b_y, i_y) = (pin_of(&b, "Y"), pin_of(&i, "Y"));
    let _ = t.commit("chain");
    Chain { db, top, b_y, i_y }
}

#[test]
fn a_root_cell_output_pin_ends_the_trace_at_the_cell() {
    let c = chain();
    // `n1` is driven by the buffer `b`.
    let none = trace_top(&c.db, c.top, Kind::Clock, Roots::none(), "n1");
    assert!(
        matches!(
            none.0,
            Traced::Port {
                inverted: false,
                ..
            }
        ),
        "{:?}",
        none.0
    );
    let at = trace_top(
        &c.db,
        c.top,
        Kind::Clock,
        [c.b_y].into_iter().collect(),
        "n1",
    );
    assert_eq!(at.0, Traced::Root { inverted: false });
}

#[test]
fn a_root_after_an_inverter_counts_its_parity_to_the_root_only() {
    let c = chain();
    // From `n2` (driven by the inverter `i`) back to the buffer output: one inversion, and the
    // buffer and the port beyond the root do not count.
    let r = trace_top(
        &c.db,
        c.top,
        Kind::Clock,
        [c.b_y].into_iter().collect(),
        "n2",
    );
    assert_eq!(r.0, Traced::Root { inverted: true });
    // The root is the inverter output itself: no inversion yet.
    let r = trace_top(
        &c.db,
        c.top,
        Kind::Clock,
        [c.i_y].into_iter().collect(),
        "n2",
    );
    assert_eq!(r.0, Traced::Root { inverted: false });
    // The first root on the way wins.
    let both: Roots = [c.b_y, c.i_y].into_iter().collect();
    let r = trace_top(&c.db, c.top, Kind::Clock, both, "n2");
    assert_eq!(r.0, Traced::Root { inverted: false });
}

#[test]
fn a_root_below_a_gate_ends_the_gate_list_at_the_root() {
    let c = chain();
    let (r, gates) = trace_top(
        &c.db,
        c.top,
        Kind::ClockThroughGates,
        [c.b_y].into_iter().collect(),
        "gclk",
    );
    assert_eq!(r, Traced::Root { inverted: true });
    assert_eq!(gates, 1);
    // A root on the inverter output, still above the gate: the gate is on the way.
    let (r, gates) = trace_top(
        &c.db,
        c.top,
        Kind::ClockThroughGates,
        [c.i_y].into_iter().collect(),
        "gclk",
    );
    assert_eq!(r, Traced::Root { inverted: false });
    assert_eq!(gates, 1);
    // Without roots the trace goes on to the port through the same gate.
    let (r, gates) = trace_top(&c.db, c.top, Kind::ClockThroughGates, Roots::none(), "gclk");
    assert!(matches!(r, Traced::Port { inverted: true, .. }), "{r:?}");
    assert_eq!(gates, 1);
}

#[test]
fn an_empty_root_set_equals_a_tracer_without_roots() {
    let c = chain();
    for kind in [Kind::Clock, Kind::ClockThroughGates, Kind::Control] {
        for n in ["n1", "n2", "gclk"] {
            let snap = c.db.snapshot();
            let d = &snap.design;
            let m = Model::new(d, d.libs.as_deref().unwrap(), c.top).unwrap();
            let vals = propagate(&m, &[]).unwrap();
            let mut plain = Tracer::new(&m, &vals, 1000);
            let a = plain.trace(kind, 0, named(d, n)).unwrap();
            let mut empty = Tracer::new(&m, &vals, 1000).with_roots(Roots::none());
            let b = empty.trace(kind, 0, named(d, n)).unwrap();
            assert_eq!(a, b, "{kind:?} {n}");
            assert_eq!(plain.gates, empty.gates);
        }
    }
    assert!(Roots::none().is_empty());
}

/// Top: `clk` -> `u` (module `sub`: `i` -> inverter `s` -> `o`, and a flop `fi` clocked by `o`)
/// -> `uo` -> flop `ft`.
struct Hier {
    db: Db,
    top: ModuleId,
    u_o: PinId,
    u_i: PinId,
}

fn hier() -> Hier {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let sub = t.add_module("sub");
    let (si, so, sd, sq) = (
        net(&mut t, sub, "i"),
        net(&mut t, sub, "o"),
        net(&mut t, sub, "d"),
        net(&mut t, sub, "q"),
    );
    port(&mut t, sub, "i", PortDir::Input, si);
    port(&mut t, sub, "o", PortDir::Output, so);
    port(&mut t, sub, "d", PortDir::Input, sd);
    cell(&mut t, sub, "s", "inv_1", &[("A", si), ("Y", so)]);
    cell(
        &mut t,
        sub,
        "fi",
        "dff_1",
        &[("CLK", so), ("D", sd), ("Q", sq)],
    );
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let (clk, d, uo, q) = (
        net(&mut t, top, "clk"),
        net(&mut t, top, "d"),
        net(&mut t, top, "uo"),
        net(&mut t, top, "q"),
    );
    port(&mut t, top, "clk", PortDir::Input, clk);
    port(&mut t, top, "d", PortDir::Input, d);
    let u = t
        .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::Module(sub))
        .unwrap();
    let mut pins = Vec::new();
    for (p, n) in [("i", clk), ("o", uo), ("d", d)] {
        let pin = t.add_pin(u, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
        pins.push((p.to_owned(), pin));
    }
    cell(
        &mut t,
        top,
        "ft",
        "dff_1",
        &[("CLK", uo), ("D", d), ("Q", q)],
    );
    let (u_o, u_i) = (pin_of(&pins, "o"), pin_of(&pins, "i"));
    let _ = t.commit("hier");
    Hier { db, top, u_o, u_i }
}

/// The trace of the net `net_name` of the module row `mi`.
fn trace_in(h: &Hier, roots: Roots, mi: usize, net_name: &str) -> Traced {
    let snap = h.db.snapshot();
    let d = &snap.design;
    let m = Model::new(d, d.libs.as_deref().unwrap(), h.top).unwrap();
    let vals = propagate(&m, &[]).unwrap();
    let mut t = Tracer::new(&m, &vals, 1000).with_roots(roots);
    let n = (0..d.nets.len())
        .map(NetId::new)
        .find(|&n| {
            d.nets.is_alive(n) && d.net_name(n) == net_name && m.mods[mi].net_ix(n).is_some()
        })
        .unwrap();
    t.trace(Kind::Clock, mi, n).unwrap()
}

#[test]
fn a_root_on_a_hierarchy_crossing_is_the_pin_and_not_the_flat_net() {
    let h = hier();
    let sub = 1;
    // The output pin of `u`, child side: the top flop's clock stops there.
    let r = trace_in(&h, [h.u_o].into_iter().collect(), 0, "uo");
    assert_eq!(r, Traced::Root { inverted: false });
    // The flop inside the block sees the same flat net below the pin; its own driver is the
    // inverter, which is no root, and the trace goes on through the port crossing to the top.
    let r = trace_in(&h, [h.u_o].into_iter().collect(), sub, "o");
    assert!(matches!(r, Traced::Port { inverted: true, .. }), "{r:?}");
    // The input pin of `u`, parent side of the port crossing: both traces leave the block there,
    // with the parity of the inverter inside.
    let roots: Roots = [h.u_i].into_iter().collect();
    assert_eq!(
        trace_in(&h, roots.clone(), sub, "o"),
        Traced::Root { inverted: true }
    );
    assert_eq!(
        trace_in(&h, roots, 0, "uo"),
        Traced::Root { inverted: true }
    );
    // No root: both reach the port.
    let r = trace_in(&h, Roots::none(), 0, "uo");
    assert!(matches!(r, Traced::Port { inverted: true, .. }), "{r:?}");
}
