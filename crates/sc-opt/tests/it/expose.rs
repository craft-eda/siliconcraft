//! What a segment exposes to its parent: the pins it leaves on its input net at their own
//! places, nothing for a segment without load, and a segment entered through a port whose fixed
//! loads lie far from its sinks.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    reason = "test code"
)]

use craft_core::geom::Point;
use craft_core::id::{InstId, ModuleId, NetId};
use craft_db::{MasterRef, Op, PortDir};
use sc_buffer::{Src, StageModel, Term};
use sc_opt::{
    Entry, Hier, Names, NetBuild, NetInput, NetRef, SegInput, Segments, apply, build_net, verify,
};

use crate::common::{World, inst, pin_of, port, sub};
use crate::tree::{DRIVER_CAP, Mock, buffers, count, driver, knobs};

/// Where the input and the output pin of every buffer of these tests are from its place, as a
/// cell has its pins inside its box: every stage estimate and every check of `applies` puts
/// them there.
pub(crate) const IN_OFF: Point = Point { x: 0, y: 300 };
pub(crate) const OUT_OFF: Point = Point { x: 0, y: 700 };

/// The buffers of the tests with their pins at [`IN_OFF`] and [`OUT_OFF`].
pub(crate) fn pinned_buffers(w: &World) -> Vec<sc_buffer::BufferCell> {
    let mut v = buffers(w);
    for b in &mut v {
        b.in_off = IN_OFF;
        b.out_off = OUT_OFF;
    }
    v
}

/// The input of a net whose sink `i` of segment `k` is at `at(k, i)`, each 1 fF. The driver is
/// at `drv`; the entry of any other segment is the centroid of its sinks, (0, 0) without one,
/// as the command computes it. The buffers have their pins off their places
/// ([`pinned_buffers`]).
pub(crate) fn input_at<'a>(
    w: &World,
    segs: &'a Segments,
    drv: Point,
    at: &dyn Fn(usize, usize) -> Point,
    kn: sc_buffer::BuildKnobs,
    model: &'a dyn StageModel,
) -> NetInput<'a> {
    let segments = segs
        .segs
        .iter()
        .enumerate()
        .map(|(k, s)| SegInput {
            module_name: format!("seg{k}"),
            sinks: (0..s.sinks.len())
                .map(|i| Term {
                    src: Src::Buf(0),
                    at: at(k, i),
                    cap_ff: 1.0,
                    fanout: 1.0,
                    max_trans: f64::INFINITY,
                    q_ps: 0.0,
                    timed: true,
                    pts: None,
                })
                .collect(),
            port_loads: vec![(0.0, 0.0); s.ports.len()],
            port_at: vec![None; s.ports.len()],
            parent_inst: None,
            block: false,
            port_out: vec![true; s.ports.len()],
            port_terms: vec![None; s.ports.len()],
            entry_at: if matches!(s.entry, Entry::Driver(_)) {
                drv
            } else {
                sc_buffer::cluster::centroid((0..s.sinks.len()).map(|i| at(k, i)))
            },
        })
        .collect();
    NetInput {
        net_name: "a".into(),
        segs,
        segments,
        driver: Some(driver(DRIVER_CAP)),
        buffers: pinned_buffers(w),
        model,
        knobs: kn,
        root_stage: false,
        keep_port: None,
        keep_driver: false,
        crit: None,
    }
}

pub(crate) fn seg_of(segs: &Segments, net: NetId) -> usize {
    segs.segs.iter().position(|s| s.net == net).unwrap()
}

/// Applies the plan, runs the self-check and then checks every stage of the result on its own:
/// for the driver `g0` (at `drv`, limit `DRIVER_CAP`) and each new buffer (at its place, the
/// limit of its cell), the Mock load over the leaf pins of its flat net at their places
/// (`places` by instance name; a new buffer drives from its output pin and loads at its input
/// pin, [`OUT_OFF`] and [`IN_OFF`] from its place in the plan), 1 fF each.
pub(crate) fn applies(
    w: &mut World,
    b: &NetBuild,
    modules: &[ModuleId],
    drv: Point,
    places: &[(&str, Point)],
) {
    applies_with(w, b, modules, drv, places, false);
}

/// [`applies`]; with `punched` the plan must bind a punched port (without it, no port), and
/// the stage of a buffer that drives one is checked over the leaf pins behind it, as any stage.
pub(crate) fn applies_with(
    w: &mut World,
    b: &NetBuild,
    modules: &[ModuleId],
    drv: Point,
    places: &[(&str, Point)],
    punched: bool,
) {
    let snap = w.db.snapshot();
    let libs = w.libs.clone();
    let hier = Hier::new(&snap.design, &libs).unwrap();
    let old = snap.design.insts.len() as usize;
    let mut names = Names::scan(&snap.design, modules);
    let mut t = w.db.begin();
    apply(
        &mut t,
        &libs,
        &mut names,
        std::slice::from_ref(&b.plan),
        &[],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    verify(&hier, &t).unwrap();
    assert_eq!(
        t.ops()
            .unwrap()
            .iter()
            .any(|o: &Op| matches!(o, Op::ConnectPort { .. })),
        punched,
        "a port was bound, or none"
    );
    let d = t.design();
    let after = Hier::new(d, &libs).unwrap();
    let pin = |p: Point, off: Point| Point {
        x: p.x + off.x,
        y: p.y + off.y,
    };
    let place = |i: InstId| -> Point {
        if i.index() >= old {
            return pin(b.plan.buffers[i.index() - old].at, IN_OFF);
        }
        let name = d.inst_name(i);
        places
            .iter()
            .find(|p| p.0 == name)
            .map_or_else(|| panic!("no place for `{name}`"), |p| p.1)
    };
    let buf2 = crate::common::cell(&libs, "BUF2");
    let mut drivers: Vec<(InstId, Point, f64, &str)> = vec![];
    for i in 0..d.insts.len() {
        let id = InstId::new(i);
        if !d.insts.is_alive(id) {
            continue;
        }
        let name = d.inst_name(id).into_owned();
        if (i as usize) < old && name == "g0" {
            drivers.push((id, drv, DRIVER_CAP, "Y"));
        } else if i as usize >= old {
            let lim = if *d.insts.master.get(id.raw()) == MasterRef::LibCell(buf2) {
                8.0
            } else {
                4.0
            };
            drivers.push((
                id,
                pin(b.plan.buffers[i as usize - old].at, OUT_OFF),
                lim,
                "X",
            ));
        }
    }
    for (id, at, lim, out) in drivers {
        let net = (*d.pins.net.get(pin_of(d, id, out).raw())).unwrap();
        let segs = after.segments(net).unwrap();
        let load: f64 = segs
            .segs
            .iter()
            .flat_map(|s| s.sinks.iter())
            .map(|&p| {
                let q = place(*d.pins.inst.get(p.raw()));
                1.0 + 0.0001 * f64::from((q.x - at.x).abs() + (q.y - at.y).abs())
            })
            .sum();
        assert!(
            load <= lim + 1e-9,
            "the stage of `{}` at {at:?} has {load} fF against {lim} fF",
            d.inst_name(id)
        );
    }
}

/// `top`: `g0` drives `a` with three sinks next to it and the input port `p` of `e` (module
/// `m2`), whose net inside has no load. The empty segment is no terminal: the driver serves
/// the three sinks alone, with no buffer.
#[test]
fn a_segment_without_load_exposes_nothing() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m2 = t.add_module("m2");
    t.set_top(Some(top)).unwrap();
    let i0 = t.add_net(craft_db::ROOT_SCOPE, "in", top).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let inner = t.add_net(craft_db::ROOT_SCOPE, "inner", m2).unwrap();
    port(&mut t, m2, "p", PortDir::Input, inner);
    inst(&w.libs, &mut t, top, "g0", "INV1", &[("A", i0), ("Y", a)]);
    for i in 0..3 {
        inst(&w.libs, &mut t, top, &format!("s{i}"), "INV1", &[("A", a)]);
    }
    sub(&mut t, top, "e", m2, &[("p", a)]);
    let _ = t.commit("empty child");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(a).unwrap();
    assert_eq!(segs.segs.len(), 2, "the empty child is a segment");
    // The driver and its sinks are far from the origin, where the empty segment has its entry.
    let far = Point { x: 1_000_000, y: 0 };
    let at = |_, _| far;
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let input = input_at(&w, &segs, far, &at, knobs(), &m);
    let b = build_net(&input).unwrap();
    assert!(b.notes.is_empty(), "{:?}", b.notes);
    assert!(b.plan.buffers.is_empty(), "{:?}", b.plan.buffers);
    assert_eq!(b.root_load_ff, 3.0);
}

/// `top`: `g0` at the origin drives `a` into the input port `p` of `c1` (module `m1`); in `m1`
/// the net has two sinks, at x = -20,000 and x = 20,000. The segment of `m1` fits one stage of
/// `BUF2` (2 fF and 4 fF of wire), and its centroid is at the driver. Seen as one point there,
/// the driver (3 fF) would serve it; with the wire to each sink it does not, so the builder puts
/// a buffer in front of it.
#[test]
fn the_parent_sees_the_wire_to_each_pin_of_a_child() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let i0 = t.add_net(craft_db::ROOT_SCOPE, "in", top).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", m1).unwrap();
    port(&mut t, m1, "p", PortDir::Input, n);
    inst(&w.libs, &mut t, top, "g0", "INV1", &[("A", i0), ("Y", a)]);
    for i in 0..2 {
        inst(&w.libs, &mut t, m1, &format!("s{i}"), "INV1", &[("A", n)]);
    }
    sub(&mut t, top, "c1", m1, &[("p", a)]);
    let _ = t.commit("spread child");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(a).unwrap();
    let kn = seg_of(&segs, n);
    let at = move |k: usize, i: usize| {
        assert_eq!(k, kn, "only the child has sinks");
        Point {
            x: if i == 0 { -20_000 } else { 20_000 },
            y: 0,
        }
    };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn_ = knobs();
    kn_.step_dbu = 10_000;
    let input = input_at(&w, &segs, Point { x: 0, y: 0 }, &at, kn_, &m);
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0018", &b), 0, "{:?}", b.notes);
    assert_eq!(b.plan.buffers.len(), 1, "{:?}", b.plan.buffers);
    assert_eq!(b.plan.buffers[0].at, Point { x: 0, y: 0 });
    // The buffer drives the two sinks (2 fF and 4 fF of wire to the two places) and the driver
    // only its input.
    assert!(b.root_load_ff <= DRIVER_CAP, "{}", b.root_load_ff);
    applies(
        &mut w,
        &b,
        &[top, m1],
        Point { x: 0, y: 0 },
        &[
            ("s0", Point { x: -20_000, y: 0 }),
            ("s1", Point { x: 20_000, y: 0 }),
        ],
    );
}

/// The pass-through: `top` drives `a` (driver `g0`) into the input port `i` of `c1` (module
/// `m1`); in `m1` the net `n` has three sinks `s<i>` at x = 0, 10, 20 and the output port `o`,
/// which leads to `b` in `top` with one sink `far` at x = 100,000. The fixed load fits one stage
/// at its own place but not with the wire from the sinks (1 fF and 10 fF of wire against 8 fF),
/// and nothing can go between the two ports.
struct Pass {
    w: World,
    top: ModuleId,
    m1: ModuleId,
    a: NetId,
    n: NetId,
    b: NetId,
}

fn pass_through() -> Pass {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let i0 = t.add_net(craft_db::ROOT_SCOPE, "in", top).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let b = t.add_net(craft_db::ROOT_SCOPE, "b", top).unwrap();
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", m1).unwrap();
    port(&mut t, m1, "i", PortDir::Input, n);
    port(&mut t, m1, "o", PortDir::Output, n);
    inst(&w.libs, &mut t, top, "g0", "INV1", &[("A", i0), ("Y", a)]);
    for i in 0..3 {
        inst(&w.libs, &mut t, m1, &format!("s{i}"), "INV1", &[("A", n)]);
    }
    inst(&w.libs, &mut t, top, "far", "INV1", &[("A", b)]);
    sub(&mut t, top, "c1", m1, &[("i", a), ("o", b)]);
    let _ = t.commit("pass-through");
    Pass {
        w,
        top,
        m1,
        a,
        n,
        b,
    }
}

const FAR: Point = Point { x: 100_000, y: 0 };

/// Builds the pass-through with the driver at `drv`.
fn build_pass(p: &Pass, drv: Point) -> NetBuild {
    let snap = p.w.db.snapshot();
    let hier = Hier::new(&snap.design, &p.w.libs).unwrap();
    let segs = hier.segments(p.a).unwrap();
    assert_eq!(segs.segs.len(), 3);
    let (kn, kb) = (seg_of(&segs, p.n), seg_of(&segs, p.b));
    assert!(matches!(segs.segs[kn].entry, Entry::Port(_)));
    let at = move |k: usize, i: usize| {
        if k == kb {
            FAR
        } else {
            Point {
                x: 10 * i as i32,
                y: 0,
            }
        }
    };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn_ = knobs();
    kn_.step_dbu = 20_000;
    kn_.punch = false;
    let input = input_at(&p.w, &segs, drv, &at, kn_, &m);
    build_net(&input).unwrap()
}

fn pass_places() -> Vec<(&'static str, Point)> {
    vec![
        ("s0", Point { x: 0, y: 0 }),
        ("s1", Point { x: 10, y: 0 }),
        ("s2", Point { x: 20, y: 0 }),
        ("far", FAR),
    ]
}

/// With the driver next to the sinks, the far load is pulled to the entry: buffers in `top`,
/// the one on `b` next to the entry, and none of `m1` near the far load. No
/// `OPT0024`, every stage within its limit.
#[test]
fn a_segment_entered_by_a_port_pulls_far_fixed_loads_to_its_entry() {
    let mut p = pass_through();
    let origin = Point { x: 0, y: 0 };
    let b = build_pass(&p, origin);
    assert_eq!(count("OPT0024", &b), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0018", &b), 0, "{:?}", b.notes);
    let on_b: Vec<_> = b
        .plan
        .buffers
        .iter()
        .filter(|x| x.input == NetRef::Existing(p.b))
        .collect();
    assert_eq!(on_b.len(), 1, "{:?}", b.plan.buffers);
    assert_eq!(on_b[0].module, p.top);
    assert!(on_b[0].at.x <= 50_000, "{:?}", on_b[0]);
    // No push: nothing in `m1` reads the port net away from the entry.
    assert!(
        !b.plan
            .buffers
            .iter()
            .any(|x| x.input == NetRef::Existing(p.n) && x.at.x >= 50_000),
        "{:?}",
        b.plan.buffers
    );
    let (top, m1) = (p.top, p.m1);
    applies(&mut p.w, &b, &[top, m1], origin, &pass_places());
}

/// With the driver next to the far load, the entry is pushed there: one buffer of `m1` reads the
/// port net next to the far load and drives the sinks through repeaters, so the signal does not
/// go to the sinks and back. No `OPT0024`, every stage within its limit.
#[test]
fn a_segment_entered_by_a_port_brings_its_sinks_to_far_fixed_loads() {
    let mut p = pass_through();
    let b = build_pass(&p, FAR);
    assert_eq!(count("OPT0024", &b), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0018", &b), 0, "{:?}", b.notes);
    let on_n: Vec<_> = b
        .plan
        .buffers
        .iter()
        .filter(|x| x.module == p.m1 && x.input == NetRef::Existing(p.n))
        .collect();
    assert_eq!(on_n.len(), 1, "{:?}", b.plan.buffers);
    assert!(on_n[0].at.x >= 50_000, "{:?}", on_n[0]);
    // No pull: nothing reads `b`.
    assert!(
        !b.plan
            .buffers
            .iter()
            .any(|x| x.input == NetRef::Existing(p.b)),
        "{:?}",
        b.plan.buffers
    );
    let (top, m1) = (p.top, p.m1);
    applies(&mut p.w, &b, &[top, m1], FAR, &pass_places());
}

/// A pass-through to two top output ports (1 fF of `set_load` each) whose places are 200,000
/// units apart: the loads stay at their ports, no stage at their centroid drives them, so the
/// net keeps `OPT0024` (the loads stay over their limit), and the message says why. The segments of the ports have no sink:
/// their entries are the places of their ports.
#[test]
fn far_fixed_loads_too_far_apart_keep_opt0024() {
    let b = far_ports(1.0);
    assert_eq!(count("OPT0045", &b), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0024", &b), 1, "{:?}", b.notes);
    let msg = &b.notes[0].message;
    for want in [
        "the 2 fixed port boundaries put 2 fF of pin load on one net, the farthest 100000 \
         database units from the entry",
        "the load with the wire, 22.14 fF, is above the limit 8 fF",
        "no load behind the fixed ports can move to the entry; at their centroid one stage \
         does not fit them either: the load with the wire, 22.14 fF",
    ] {
        assert!(msg.contains(want), "{want}: {msg}");
    }
}

/// The same two ports with 6 fF each: the fixed loads of `m1` stay on its net over the limit
/// (12 fF against 8 fF, 13 fF with the pin of the sink), so `m1` exposes more than the largest buffer can drive at the pin of
/// `c1` in `top`. That pin goes alone behind the largest buffer (`OPT0045`, not `OPT0016`: no
/// pin of the design has that capacitance, it is the load behind the pin).
#[test]
fn a_child_that_exposes_more_than_a_buffer_drives_is_named_by_its_own_code() {
    let b = far_ports(6.0);
    assert_eq!(count("OPT0024", &b), 1, "{:?}", b.notes);
    assert_eq!(count("OPT0016", &b), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0045", &b), 1, "{:?}", b.notes);
    let msg = &b
        .notes
        .iter()
        .find(|n| n.code().as_str() == "OPT0045")
        .unwrap()
        .message;
    assert!(
        msg.contains("leads into a child module that puts 13 fF on the net")
            && msg.contains("goes alone behind `BUF2`")
            && !msg.contains("has an input capacitance"),
        "{msg}"
    );
}

/// Two output ports of `m1`, each bound to a net of `top` with a load of `load` fF at the
/// output port, 100,000 units to either side of the driver; no punch.
fn far_ports(load: f64) -> NetBuild {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let i0 = t.add_net(craft_db::ROOT_SCOPE, "in", top).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let (b1, b2) = (
        t.add_net(craft_db::ROOT_SCOPE, "b1", top).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "b2", top).unwrap(),
    );
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", m1).unwrap();
    port(&mut t, m1, "i", PortDir::Input, n);
    port(&mut t, m1, "o1", PortDir::Output, n);
    port(&mut t, m1, "o2", PortDir::Output, n);
    port(&mut t, top, "out1", PortDir::Output, b1);
    port(&mut t, top, "out2", PortDir::Output, b2);
    inst(&w.libs, &mut t, top, "g0", "INV1", &[("A", i0), ("Y", a)]);
    inst(&w.libs, &mut t, m1, "s0", "INV1", &[("A", n)]);
    sub(&mut t, top, "c1", m1, &[("i", a), ("o1", b1), ("o2", b2)]);
    let _ = t.commit("two far ports");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(a).unwrap();
    let (k1, k2) = (seg_of(&segs, b1), seg_of(&segs, b2));
    let at = |_, _| Point { x: 0, y: 0 };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.punch = false;
    let mut input = input_at(&w, &segs, Point { x: 0, y: 0 }, &at, kn, &m);
    for (k, x) in [(k1, 100_000), (k2, -100_000)] {
        assert_eq!(segs.segs[k].ports.len(), 1);
        input.segments[k].port_loads[0] = (load, 1.0);
        input.segments[k].port_at[0] = Some(Point { x, y: 0 });
    }
    build_net(&input).unwrap()
}

/// `m1` drives `n` (driver `g0` at the origin) out through `q1` and `q2` to `a1` and `a2` of
/// `top`, one sink each, at x = 100,000 and x = -100,000: no stage at their centroid drives the
/// two, and without a punch it was `OPT0024`. Each sink is pulled to the driver: repeaters
/// in `top` and a buffer next to the driver on each net. Every stage meets its limit.
#[test]
fn fixed_loads_far_apart_are_pulled_to_the_driver() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let (a1, a2) = (
        t.add_net(craft_db::ROOT_SCOPE, "a1", top).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "a2", top).unwrap(),
    );
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", m1).unwrap();
    let i1 = t.add_net(craft_db::ROOT_SCOPE, "i1", m1).unwrap();
    port(&mut t, m1, "q1", PortDir::Output, n);
    port(&mut t, m1, "q2", PortDir::Output, n);
    inst(&w.libs, &mut t, m1, "g0", "INV1", &[("A", i1), ("Y", n)]);
    inst(&w.libs, &mut t, top, "r0", "INV1", &[("A", a1)]);
    inst(&w.libs, &mut t, top, "l0", "INV1", &[("A", a2)]);
    sub(&mut t, top, "c1", m1, &[("q1", a1), ("q2", a2)]);
    let _ = t.commit("far apart");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(n).unwrap();
    let (k1, k2) = (seg_of(&segs, a1), seg_of(&segs, a2));
    let at = move |k: usize, _| {
        if k == k1 {
            Point { x: 100_000, y: 0 }
        } else {
            assert_eq!(k, k2);
            Point { x: -100_000, y: 0 }
        }
    };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.punch = false;
    kn.step_dbu = 20_000;
    let origin = Point { x: 0, y: 0 };
    let input = input_at(&w, &segs, origin, &at, kn, &m);
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0024", &b), 0, "{:?}", b.notes);
    for net in [a1, a2] {
        let on: Vec<_> = b
            .plan
            .buffers
            .iter()
            .filter(|x| x.input == NetRef::Existing(net))
            .collect();
        assert_eq!(on.len(), 1, "{:?}", b.plan.buffers);
        assert_eq!(on[0].at, origin);
        assert_eq!(on[0].module, top);
    }
    let places = [
        ("r0", Point { x: 100_000, y: 0 }),
        ("l0", Point { x: -100_000, y: 0 }),
    ];
    applies(&mut w, &b, &[top, m1], origin, &places);
}

/// A pull that fails after its first group changed the plan leaves no trace, and the push goes
/// on. `m1` passes `n` from `i` (driver `g0` in `top` at the origin) to its three sinks at x = 0
/// to 20 and to `o1` and `o2`: `b1` has two sinks at x = 60,000 and 60,010, `b2` one at 90,000.
/// No repeaters are allowed (`dp_sinks` = 0). The pull runs first (the driver is at the entry):
/// the two sinks of `b1` get a buffer and then fit from the entry, the sink of `b2` needs
/// repeaters, so the pull is taken back. The push then moves the entry between the far loads,
/// where one stage fits them; the sinks of `m1` get their own buffer and cannot be bridged
/// (`OPT0018`). No buffer of the pull is left in `top`, and the plan passes the self-check.
#[test]
fn a_failed_pull_leaves_the_plan_as_it_was() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let i0 = t.add_net(craft_db::ROOT_SCOPE, "in", top).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let (b1, b2) = (
        t.add_net(craft_db::ROOT_SCOPE, "b1", top).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "b2", top).unwrap(),
    );
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", m1).unwrap();
    port(&mut t, m1, "i", PortDir::Input, n);
    port(&mut t, m1, "o1", PortDir::Output, n);
    port(&mut t, m1, "o2", PortDir::Output, n);
    inst(&w.libs, &mut t, top, "g0", "INV1", &[("A", i0), ("Y", a)]);
    for i in 0..3 {
        inst(&w.libs, &mut t, m1, &format!("s{i}"), "INV1", &[("A", n)]);
    }
    for i in 0..2 {
        inst(&w.libs, &mut t, top, &format!("r{i}"), "INV1", &[("A", b1)]);
    }
    inst(&w.libs, &mut t, top, "l0", "INV1", &[("A", b2)]);
    sub(&mut t, top, "c1", m1, &[("i", a), ("o1", b1), ("o2", b2)]);
    let _ = t.commit("pull then push");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(a).unwrap();
    let (k1, k2) = (seg_of(&segs, b1), seg_of(&segs, b2));
    let at = move |k: usize, i: usize| {
        let x = 10 * i32::try_from(i).unwrap();
        if k == k1 {
            Point {
                x: 60_000 + x,
                y: 0,
            }
        } else if k == k2 {
            Point { x: 90_000, y: 0 }
        } else {
            Point { x, y: 0 }
        }
    };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.punch = false;
    kn.dp_sinks = 0;
    let input = input_at(&w, &segs, Point { x: 0, y: 0 }, &at, kn, &m);
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0024", &b), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0018", &b), 2, "{:?}", b.notes);
    assert!(
        b.notes[0]
            .message
            .contains("1 terminals are more than `opt.buffer.dp_sinks` = 0"),
        "{:?}",
        b.notes
    );
    // The one buffer is the cluster of the sinks of `m1`; nothing of the pull is left.
    assert_eq!(b.plan.buffers.len(), 1, "{:?}", b.plan.buffers);
    assert_eq!(b.plan.buffers[0].module, m1);
    assert_eq!(b.plan.buffers[0].at, Point { x: 10, y: 0 });
    assert_eq!(b.plan.moves.len(), 3, "{:?}", b.plan.moves);
    let libs = w.libs.clone();
    let mut names = Names::scan(&snap.design, &[top, m1]);
    let mut t = w.db.begin();
    apply(
        &mut t,
        &libs,
        &mut names,
        &[b.plan],
        &[],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    verify(&hier, &t).unwrap();
}

/// Two levels: `m1` drives `n` (driver `g0` at the origin) out through `q1` and `q2` to `a1`
/// and `a2` of `mid`, which go on through the ports `o1` and `o2` of `mid` to `b1` and `b2` of
/// `top`, one sink each (`r0` at x = 100,000, `l0` at x = -100,000). `a1` has a sink of its own,
/// `k0` at x = 99,000; `a2` passes the signal through. The segments of `mid` have ports of
/// their own, so a pull that takes only segments without ports has nothing to take.
struct Deep {
    w: World,
    top: ModuleId,
    mid: ModuleId,
    m1: ModuleId,
    n: NetId,
    a1: NetId,
    a2: NetId,
    b1: NetId,
    b2: NetId,
}

fn deep() -> Deep {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let mid = t.add_module("mid");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let (b1, b2) = (
        t.add_net(craft_db::ROOT_SCOPE, "b1", top).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "b2", top).unwrap(),
    );
    let (a1, a2) = (
        t.add_net(craft_db::ROOT_SCOPE, "a1", mid).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "a2", mid).unwrap(),
    );
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", m1).unwrap();
    let i1 = t.add_net(craft_db::ROOT_SCOPE, "i1", m1).unwrap();
    port(&mut t, m1, "q1", PortDir::Output, n);
    port(&mut t, m1, "q2", PortDir::Output, n);
    port(&mut t, mid, "o1", PortDir::Output, a1);
    port(&mut t, mid, "o2", PortDir::Output, a2);
    inst(&w.libs, &mut t, m1, "g0", "INV1", &[("A", i1), ("Y", n)]);
    inst(&w.libs, &mut t, mid, "k0", "INV1", &[("A", a1)]);
    inst(&w.libs, &mut t, top, "r0", "INV1", &[("A", b1)]);
    inst(&w.libs, &mut t, top, "l0", "INV1", &[("A", b2)]);
    sub(&mut t, mid, "c1", m1, &[("q1", a1), ("q2", a2)]);
    sub(&mut t, top, "c2", mid, &[("o1", b1), ("o2", b2)]);
    let _ = t.commit("two levels");
    Deep {
        w,
        top,
        mid,
        m1,
        n,
        a1,
        a2,
        b1,
        b2,
    }
}

fn deep_places() -> Vec<(&'static str, Point)> {
    vec![
        ("r0", Point { x: 100_000, y: 0 }),
        ("l0", Point { x: -100_000, y: 0 }),
        ("k0", Point { x: 99_000, y: 0 }),
    ]
}

fn build_deep(d: &Deep, dp_sinks: usize) -> NetBuild {
    build_deep_with(d, dp_sinks, false)
}

fn build_deep_with(d: &Deep, dp_sinks: usize, punch: bool) -> NetBuild {
    let snap = d.w.db.snapshot();
    let hier = Hier::new(&snap.design, &d.w.libs).unwrap();
    let segs = hier.segments(d.n).unwrap();
    assert_eq!(segs.segs.len(), 5);
    let (ka1, ka2) = (seg_of(&segs, d.a1), seg_of(&segs, d.a2));
    let (kb1, kb2) = (seg_of(&segs, d.b1), seg_of(&segs, d.b2));
    for k in [ka1, ka2] {
        assert!(matches!(segs.segs[k].entry, Entry::Pin(_)));
        assert_eq!(
            segs.segs[k].ports.len(),
            1,
            "the segments of `mid` have a port"
        );
    }
    let at = move |k: usize, _| {
        if k == kb1 {
            Point { x: 100_000, y: 0 }
        } else if k == kb2 {
            Point { x: -100_000, y: 0 }
        } else {
            assert_eq!(k, ka1, "only `a1` of `mid` has a sink");
            Point { x: 99_000, y: 0 }
        }
    };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.punch = punch;
    kn.step_dbu = 20_000;
    kn.dp_sinks = dp_sinks;
    let mut input = input_at(&d.w, &segs, Point { x: 0, y: 0 }, &at, kn, &m);
    if punch {
        let k = seg_of(&segs, d.n);
        input.segments[k].parent_inst = hier.parent_inst(d.m1);
    }
    build_net(&input).unwrap()
}

/// With the punch on, both ports of `m1` lead to segments of `mid` that have a
/// port of their own, which a new port does not take: the message gives that reason, not a count
/// only.
#[test]
fn a_port_behind_a_segment_with_ports_of_its_own_is_named_in_opt0024() {
    let d = deep();
    let b = build_deep_with(&d, 0, true);
    assert_eq!(b.plan.punches.len(), 0, "{:?}", b.notes);
    let msg = &b
        .notes
        .iter()
        .find(|n| n.code().as_str() == "OPT0024")
        .unwrap()
        .message;
    assert!(
        msg.contains(
            "0 of the ports lead to segments of the parent module that can move, fewer than \
             two (2 port(s): the segment behind it has ports of its own)"
        ),
        "{msg}"
    );
}

/// The loads behind the two far fixed ports of `m1` pass through one more module boundary.
/// Each group of the segments behind them is pulled to the driver in its own module: a buffer
/// at the origin on `a1` (for `k0`), on `b1` and on `b2`; `a2` only passes the signal and gets
/// none. No `OPT0024`, and every stage meets its limit.
#[test]
fn fixed_loads_far_apart_are_pulled_through_a_module_boundary() {
    let mut d = deep();
    let b = build_deep(&d, 64);
    assert_eq!(count("OPT0024", &b), 0, "{:?}", b.notes);
    let origin = Point { x: 0, y: 0 };
    for (net, module) in [(d.a1, d.mid), (d.b1, d.top), (d.b2, d.top)] {
        let on: Vec<_> = b
            .plan
            .buffers
            .iter()
            .filter(|x| x.input == NetRef::Existing(net))
            .collect();
        assert_eq!(on.len(), 1, "{:?}", b.plan.buffers);
        assert_eq!(on[0].at, origin);
        assert_eq!(on[0].module, module);
    }
    assert!(
        !b.plan
            .buffers
            .iter()
            .any(|x| x.input == NetRef::Existing(d.a2)),
        "{:?}",
        b.plan.buffers
    );
    let (top, mid, m1) = (d.top, d.mid, d.m1);
    applies(&mut d.w, &b, &[top, mid, m1], origin, &deep_places());
}

/// The same with no repeaters (`dp_sinks` = 0): the group of `a1` cannot be brought to the
/// driver, so the pull is not made and `OPT0024` stays; the message names the step that
/// failed, not that nothing could move.
#[test]
fn a_pull_through_a_module_boundary_that_cannot_bridge_keeps_opt0024() {
    let d = deep();
    let b = build_deep(&d, 0);
    assert_eq!(count("OPT0024", &b), 1, "{:?}", b.notes);
    let msg = &b
        .notes
        .iter()
        .find(|n| n.code().as_str() == "OPT0024")
        .unwrap()
        .message;
    for want in [
        "the 2 fixed port boundaries put 3 fF of pin load on one net",
        "the loads behind a fixed port cannot be brought to the entry: 1 terminals are more \
         than `opt.buffer.dp_sinks` = 0",
    ] {
        assert!(msg.contains(want), "{want}: {msg}");
    }
}

/// `top`: `g0` at the origin drives `a` into the input port `i` of `c1` (module `m1`); in `m1`
/// the sink `s1` lies 100,000 units to the left of the entry (the origin), and the port `q1`
/// leads to `a1` of `top`, whose sink `r0` lies 60,000 units to the right. The fixed load
/// alone fits one stage from the entry (7.07 of 8 fF), but leaves no room for a repeater input
/// there, so the repeaters with it cannot reach `s1`.
struct Fills {
    w: World,
    top: ModuleId,
    m1: ModuleId,
    a1: NetId,
    b: NetBuild,
}

fn fills_entry(step_dbu: i64, dp_sinks: usize) -> Fills {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let i0 = t.add_net(craft_db::ROOT_SCOPE, "in", top).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let a1 = t.add_net(craft_db::ROOT_SCOPE, "a1", top).unwrap();
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", m1).unwrap();
    port(&mut t, m1, "i", PortDir::Input, n);
    port(&mut t, m1, "q1", PortDir::Output, n);
    inst(&w.libs, &mut t, top, "g0", "INV1", &[("A", i0), ("Y", a)]);
    inst(&w.libs, &mut t, m1, "s1", "INV1", &[("A", n)]);
    inst(&w.libs, &mut t, top, "r0", "INV1", &[("A", a1)]);
    sub(&mut t, top, "c1", m1, &[("i", a), ("q1", a1)]);
    let _ = t.commit("fixed load fills the entry stage");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(a).unwrap();
    let (k1, kn) = (seg_of(&segs, a1), seg_of(&segs, n));
    assert!(matches!(segs.segs[kn].entry, Entry::Port(_)));
    let at = move |k: usize, _| {
        if k == k1 {
            Point { x: 60_000, y: 0 }
        } else {
            Point { x: -100_000, y: 0 }
        }
    };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn_ = knobs();
    kn_.punch = false;
    kn_.step_dbu = step_dbu;
    kn_.dp_sinks = dp_sinks;
    let mut input = input_at(&w, &segs, Point { x: 0, y: 0 }, &at, kn_, &m);
    input.segments[kn].entry_at = Point { x: 0, y: 0 };
    let b = build_net(&input).unwrap();
    Fills { w, top, m1, a1, b }
}

/// The buffers that read `net`.
fn on_net(b: &NetBuild, net: NetId) -> Vec<sc_opt::NewBuffer> {
    b.plan
        .buffers
        .iter()
        .filter(|x| x.input == NetRef::Existing(net))
        .copied()
        .collect()
}

/// The load behind `q1` is pulled to the entry (a buffer on `a1` there), and the repeaters
/// then reach `s1`: no `OPT0018`, and every stage meets its limit.
#[test]
fn a_fixed_load_that_fills_the_entry_stage_is_pulled_for_the_repeaters() {
    let mut f = fills_entry(20_000, 64);
    let b = f.b.clone();
    assert_eq!(count("OPT0018", &b), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0024", &b), 0, "{:?}", b.notes);
    let origin = Point { x: 0, y: 0 };
    let on = on_net(&b, f.a1);
    assert_eq!(on.len(), 1, "{:?}", b.plan.buffers);
    assert_eq!((on[0].at, on[0].module), (origin, f.top));
    let places = [
        ("s1", Point { x: -100_000, y: 0 }),
        ("r0", Point { x: 60_000, y: 0 }),
    ];
    let (top, m1) = (f.top, f.m1);
    applies(&mut f.w, &b, &[top, m1], origin, &places);
}

/// With no candidate between the entry and `s1` (a step longer than the edge) the repeaters
/// fail with the pulled load as well: the pull is taken back, so no buffer reads `a1`, and the
/// `OPT0018` of the segment gives both reasons.
#[test]
fn a_pull_that_does_not_help_the_repeaters_is_taken_back() {
    let f = fills_entry(1_000_000, 64);
    let b = &f.b;
    assert!(on_net(b, f.a1).is_empty(), "{:?}", b.plan.buffers);
    // Nothing of the pull is left: no buffer at all, and no level counted for it.
    assert!(b.plan.buffers.is_empty(), "{:?}", b.plan.buffers);
    assert_eq!(b.levels, 0);
    let msg = &b
        .notes
        .iter()
        .find(|n| n.code().as_str() == "OPT0018" && n.message.contains("segment 1"))
        .unwrap()
        .message;
    assert!(
        msg.contains(
            "no placement of buffers at the candidates (step 1000000 database units) gives \
             every stage within the limits; the loads behind the fixed ports were pulled to \
             the entry and the repeaters still cannot bridge the terminals: no placement"
        ),
        "{msg}"
    );
}

/// A level of more terminals than `dp_sinks`, each too far from the next for one stage: the
/// terminals are split along the tree, each run gets its repeaters, and the levels go on from
/// their roots. No `OPT0018`, every terminal is reached and every stage meets its limit.
#[test]
fn a_level_above_dp_sinks_on_a_net_across_the_die_is_built() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", top).unwrap();
    let i = t.add_net(craft_db::ROOT_SCOPE, "i", top).unwrap();
    inst(&w.libs, &mut t, top, "g0", "INV1", &[("A", i), ("Y", n)]);
    // 14 with runs of 4: the last run holds two terminals too far apart for one stage.
    let names: Vec<String> = (0..14).map(|k| format!("s{k}")).collect();
    for s in &names {
        inst(&w.libs, &mut t, top, s, "INV1", &[("A", n)]);
    }
    let _ = t.commit("a net across the die");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(n).unwrap();
    assert_eq!(segs.segs[0].sinks.len(), 14);
    let place = |k: i32| Point {
        x: (k + 1) * 60_000,
        y: 0,
    };
    let at = |_: usize, k: usize| place(i32::try_from(k).unwrap());
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.step_dbu = 5_000;
    kn.dp_sinks = 4;
    let input = input_at(&w, &segs, Point { x: 0, y: 0 }, &at, kn, &m);
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0018", &b), 0, "{:?}", b.notes);
    assert_ne!(b.plan.buffers.len(), 0);
    let places: Vec<(&str, Point)> = names
        .iter()
        .zip(0_i32..)
        .map(|(s, k)| (s.as_str(), place(k)))
        .collect();
    applies(&mut w, &b, &[top], Point { x: 0, y: 0 }, &places);
}

/// The runs of a split level are covered on several threads and merged in run order: the plan
/// is the same at one, two and five threads, and the buffers of the runs are numbered on from
/// each other (every buffer input is set, every net a buffer drives is its own).
#[test]
fn the_runs_of_a_split_level_make_the_same_plan_at_any_thread_count() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", top).unwrap();
    let i = t.add_net(craft_db::ROOT_SCOPE, "i", top).unwrap();
    inst(&w.libs, &mut t, top, "g0", "INV1", &[("A", i), ("Y", n)]);
    let names: Vec<String> = (0..40).map(|k| format!("s{k}")).collect();
    for s in &names {
        inst(&w.libs, &mut t, top, s, "INV1", &[("A", n)]);
    }
    let _ = t.commit("a net across the die");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(n).unwrap();
    let at = |_: usize, k: usize| Point {
        x: (i32::try_from(k).unwrap() + 1) * 60_000,
        y: 0,
    };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.step_dbu = 5_000;
    kn.dp_sinks = 4;
    let input = input_at(&w, &segs, Point { x: 0, y: 0 }, &at, kn, &m);
    let plan_at = |threads: usize| {
        let b = craft_kernel::run_at(threads, || build_net(&input).unwrap()).unwrap();
        (format!("{:?}", b.plan), b.vg_work, b.vg_candidates)
    };
    let one = plan_at(1);
    assert_eq!(one, plan_at(2));
    assert_eq!(one, plan_at(5));
    let b = build_net(&input).unwrap();
    assert!(b.plan.buffers.len() > 10, "{}", b.plan.buffers.len());
    // Every buffer drives a net of its own, and no input was left unset.
    let mut driven = std::collections::BTreeSet::new();
    for buf in &b.plan.buffers {
        let NetRef::New(o) = buf.output else {
            panic!("a buffer drives a net of the design: {buf:?}");
        };
        assert!(driven.insert(o), "net {o} has two drivers");
        assert!((o as usize) < b.plan.nets.len(), "{buf:?}");
        assert_ne!(buf.input, NetRef::New(u32::MAX), "{buf:?}");
    }
}

/// A run of a split level that meets the limits as one stage but not the gain of a stage gets
/// no buffer over all of it: it is halved, and here, where one sink already fills the gain of
/// the largest buffer, the sinks stay as they are. No new buffer drives more than two sinks.
#[test]
fn a_run_above_the_gain_of_a_stage_is_halved() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", top).unwrap();
    let i = t.add_net(craft_db::ROOT_SCOPE, "i", top).unwrap();
    inst(&w.libs, &mut t, top, "g0", "INV1", &[("A", i), ("Y", n)]);
    let names: Vec<String> = (0..8).map(|k| format!("s{k}")).collect();
    for s in &names {
        inst(&w.libs, &mut t, top, s.as_str(), "INV1", &[("A", n)]);
    }
    let _ = t.commit("a net with close sinks");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(n).unwrap();
    let at = |_: usize, k: usize| Point {
        x: (i32::try_from(k).unwrap() + 1) * 1_000,
        y: 0,
    };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.step_dbu = 5_000;
    kn.dp_sinks = 4;
    kn.gain = 0.1;
    let input = input_at(&w, &segs, Point { x: 0, y: 0 }, &at, kn, &m);
    let b = build_net(&input).unwrap();
    let mut drives = std::collections::BTreeMap::<u32, u32>::new();
    for mv in &b.plan.moves {
        if let NetRef::New(k) = mv.to {
            *drives.entry(k).or_default() += 1;
        }
    }
    // The sinks of each new net; the levels above them are the ordinary levels.
    let most = drives.values().copied().max().unwrap_or(0);
    assert!(most <= 2, "{drives:?} {:?}", b.plan.buffers);
}

/// Above `dp_sinks` the repeaters fail whatever the fixed loads are, so no pull is tried: no
/// buffer reads `a1`, and the `OPT0018` names only the count.
#[test]
fn no_pull_for_the_repeaters_above_dp_sinks() {
    let f = fills_entry(20_000, 0);
    let b = &f.b;
    assert!(on_net(b, f.a1).is_empty(), "{:?}", b.plan.buffers);
    let msg = &b
        .notes
        .iter()
        .find(|n| n.code().as_str() == "OPT0018" && n.message.contains("segment 1"))
        .unwrap()
        .message;
    assert!(
        msg.contains(
            "no repeaters were built: 1 terminals are more than `opt.buffer.dp_sinks` = 0; the \
             tree stops here"
        ),
        "{msg}"
    );
}
