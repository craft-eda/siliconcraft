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

use sc_core::geom::Point;
use sc_core::id::{InstId, ModuleId, NetId};
use sc_core::names::NameLookup;
use sc_db::{MasterRef, Op, PortDir};
use sc_opt::{
    Entry, Hier, Names, NetBuild, NetInput, NetRef, SegInput, Segments, Src, StageModel, Term,
    apply, build_net, verify,
};

use crate::common::{World, inst, pin_of, port, sub};
use crate::tree::{DRIVER_CAP, Mock, buffers, count, driver, knobs};

/// The input of a net whose sink `i` of segment `k` is at `at(k, i)`, each 1 fF. The driver is
/// at `drv`; the entry of any other segment is the centroid of its sinks, (0, 0) without one,
/// as the command computes it.
pub(crate) fn input_at<'a>(
    w: &World,
    segs: &'a Segments,
    drv: Point,
    at: &dyn Fn(usize, usize) -> Point,
    kn: sc_opt::BuildKnobs,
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
                    pts: None,
                })
                .collect(),
            port_loads: vec![(0.0, 0.0); s.ports.len()],
            port_at: vec![None; s.ports.len()],
            parent_inst: None,
            port_out: vec![true; s.ports.len()],
            entry_at: if matches!(s.entry, Entry::Driver(_)) {
                drv
            } else {
                sc_opt::cluster::centroid((0..s.sinks.len()).map(|i| at(k, i)))
            },
        })
        .collect();
    NetInput {
        net_name: "a".into(),
        segs,
        segments,
        driver: Some(driver(DRIVER_CAP)),
        buffers: buffers(w),
        model,
        knobs: kn,
    }
}

pub(crate) fn seg_of(segs: &Segments, net: NetId) -> usize {
    segs.segs.iter().position(|s| s.net == net).unwrap()
}

/// Applies the plan, runs the self-check and then checks every stage of the result on its own:
/// for the driver `g0` (at `drv`, limit `DRIVER_CAP`) and each new buffer (at its place, the
/// limit of its cell), the Mock load over the leaf pins of its flat net at their places
/// (`places` by instance name, a new buffer at its place in the plan), 1 fF each.
pub(crate) fn applies(
    w: &mut World,
    b: &NetBuild,
    modules: &[ModuleId],
    drv: Point,
    places: &[(&str, Point)],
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
    )
    .unwrap();
    verify(&hier, &t).unwrap();
    assert!(
        !t.ops()
            .unwrap()
            .iter()
            .any(|o: &Op| matches!(o, Op::ConnectPort { .. })),
        "a port was bound"
    );
    let d = t.design();
    let after = Hier::new(d, &libs).unwrap();
    let place = |i: InstId| -> Point {
        if i.index() >= old {
            return b.plan.buffers[i.index() - old].at;
        }
        let name = d.name(*d.insts.name.get(i.raw()));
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
        let name = d.name(*d.insts.name.get(id.raw())).to_owned();
        if (i as usize) < old && name == "g0" {
            drivers.push((id, drv, DRIVER_CAP, "Y"));
        } else if i as usize >= old {
            let lim = if *d.insts.master.get(id.raw()) == MasterRef::LibCell(buf2) {
                8.0
            } else {
                4.0
            };
            drivers.push((id, place(id), lim, "X"));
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
            d.name(*d.insts.name.get(id.raw()))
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
    let i0 = t.add_net("in", top).unwrap();
    let a = t.add_net("a", top).unwrap();
    let inner = t.add_net("inner", m2).unwrap();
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
    assert!(!b.given_up, "{:?}", b.notes);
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
    let i0 = t.add_net("in", top).unwrap();
    let a = t.add_net("a", top).unwrap();
    let n = t.add_net("n", m1).unwrap();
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
    assert!(!b.given_up, "{:?}", b.notes);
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
    let i0 = t.add_net("in", top).unwrap();
    let a = t.add_net("a", top).unwrap();
    let b = t.add_net("b", top).unwrap();
    let n = t.add_net("n", m1).unwrap();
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
/// the one on `b` next to the entry, and none of `m1` near the far load. Not given up, no
/// `OPT0024`, every stage within its limit.
#[test]
fn a_segment_entered_by_a_port_pulls_far_fixed_loads_to_its_entry() {
    let mut p = pass_through();
    let origin = Point { x: 0, y: 0 };
    let b = build_pass(&p, origin);
    assert!(!b.given_up, "{:?}", b.notes);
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
/// go to the sinks and back. Not given up, no `OPT0024`, every stage within its limit.
#[test]
fn a_segment_entered_by_a_port_brings_its_sinks_to_far_fixed_loads() {
    let mut p = pass_through();
    let b = build_pass(&p, FAR);
    assert!(!b.given_up, "{:?}", b.notes);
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
/// net is still given up, and the message says why. The segments of the ports have no sink:
/// their entries are the places of their ports.
#[test]
fn far_fixed_loads_too_far_apart_keep_opt0024() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let i0 = t.add_net("in", top).unwrap();
    let a = t.add_net("a", top).unwrap();
    let (b1, b2) = (t.add_net("b1", top).unwrap(), t.add_net("b2", top).unwrap());
    let n = t.add_net("n", m1).unwrap();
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
        input.segments[k].port_loads[0] = (1.0, 1.0);
        input.segments[k].port_at[0] = Some(Point { x, y: 0 });
    }
    let b = build_net(&input).unwrap();
    assert!(b.given_up);
    assert_eq!(count("OPT0024", &b), 1, "{:?}", b.notes);
    let msg = &b.notes[0].message;
    for want in [
        "the 2 fixed port boundaries put 2 fF of pin load on one net, the farthest 100000 \
         database units from the entry",
        "the load with the wire, 22 fF, is above the limit 8 fF",
        "no load behind the fixed ports can move to the entry; at their centroid one stage \
         does not fit them either: the load with the wire, 22 fF",
    ] {
        assert!(msg.contains(want), "{want}: {msg}");
    }
}

/// `m1` drives `n` (driver `g0` at the origin) out through `q1` and `q2` to `a1` and `a2` of
/// `top`, one sink each, at x = 100,000 and x = -100,000: no stage at their centroid drives the
/// two, and without a punch the net was given up. Each sink is pulled to the driver: repeaters
/// in `top` and a buffer next to the driver on each net. Every stage meets its limit.
#[test]
fn fixed_loads_far_apart_are_pulled_to_the_driver() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let (a1, a2) = (t.add_net("a1", top).unwrap(), t.add_net("a2", top).unwrap());
    let n = t.add_net("n", m1).unwrap();
    let i1 = t.add_net("i1", m1).unwrap();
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
    assert!(!b.given_up, "{:?}", b.notes);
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
    let i0 = t.add_net("in", top).unwrap();
    let a = t.add_net("a", top).unwrap();
    let (b1, b2) = (t.add_net("b1", top).unwrap(), t.add_net("b2", top).unwrap());
    let n = t.add_net("n", m1).unwrap();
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
    assert!(!b.given_up, "{:?}", b.notes);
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
    apply(&mut t, &libs, &mut names, &[b.plan], &[]).unwrap();
    verify(&hier, &t).unwrap();
}
