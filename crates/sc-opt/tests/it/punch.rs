//! Port punching: the builder, the edit and the self-check on a module with two output ports
//! on one net.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_precision_loss,
    reason = "test code"
)]

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{InstId, ModuleId, NetId, PortId};
use craft_core::names::NameLookup;
use craft_db::{Design, PortDir, set_block};
use sc_opt::{
    BufferPlan, Hier, Names, NetRef, NewBuffer, PinMove, Punch, Verified, apply, build_net, verify,
};

use crate::common::{World, cell, inst, pin_of, port, sub};
use crate::expose::{applies, applies_with, input_at, seg_of};
use crate::tree::{Mock, TwoPorts, count, driver, input_of, knobs, two_ports};

fn inst_named(d: &Design, name: &str) -> InstId {
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == name)
        .unwrap()
}

/// The input pins of leaf cells on `net`, each 1 fF in the test library.
fn leaf_loads(d: &Design, net: NetId) -> usize {
    d.net_pins()
        .row(net.index())
        .iter()
        .filter(|&&p| {
            let i = *d.pins.inst.get(p.raw());
            matches!(d.insts.master.get(i.raw()), craft_db::MasterRef::LibCell(_))
                && d.name(*d.pins.port.get(p.raw())) == "A"
        })
        .count()
}

fn run_builder(u: &mut TwoPorts, punch: bool, limit: f64) -> sc_opt::NetBuild {
    let snap = u.w.db.snapshot();
    let hier = Hier::new(&snap.design, &u.w.libs).unwrap();
    let segs = hier.segments(u.n1).unwrap();
    let at = |_| Point { x: 0, y: 0 };
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.punch = punch;
    let mut input = input_of(&u.w, &segs, &at, 1.0, Some(driver(limit)), kn, &m);
    input.segments[0].parent_inst = hier.parent_inst(u.m1);
    input.segments[0].block = hier.is_block(u.m1);
    build_net(&input).unwrap()
}

/// A block keeps its ports: with `m1` a block the builder makes no port in it and serves the
/// two ports as it does with the knob off (a buffer at the driver of each net, in `top`).
#[test]
fn no_port_is_punched_into_a_block() {
    let mut u = two_ports(5);
    let mut t = u.w.db.begin();
    craft_db::set_block(&mut t, "m1").unwrap();
    let _ = t.commit("block");
    let b = run_builder(&mut u, true, 4.0);
    assert_eq!(b.plan.punches.len(), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0032", &b), 0, "{:?}", b.notes);
    assert_eq!(b.root_load_ff, 2.0);
    // The net is marked as stopped at the block (the module of the mock input), for the note `OPT0156`.
    assert_eq!(b.block_stop.as_deref(), Some("m"));
    let n = sc_opt::engine::cross::block_stop_note(1, &["m1".to_owned()].into_iter().collect());
    assert_eq!(n.code().as_str(), "OPT0156");
    assert!(
        n.message.starts_with("1 nets stopped at a block boundary"),
        "{}",
        n.message
    );
}

/// The ten sinks behind the two ports are served by buffers in `top`, one buffer in `m1`
/// drives the new port from `n1`, the limits are met in every module, and the self-check
/// passes.
#[test]
fn two_ports_beyond_one_stage_get_one_new_port() {
    let mut u = two_ports(5);
    let b = run_builder(&mut u, true, 4.0);
    assert_eq!(count("OPT0024", &b), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0032", &b), 1, "{:?}", b.notes);
    assert_eq!(b.plan.punches.len(), 1);
    let snap = u.w.db.snapshot();
    let hier = Hier::new(&snap.design, &u.w.libs).unwrap();
    let libs = u.w.libs.clone();
    let mut names = Names::scan(&snap.design, &[u.top, u.m1]);
    let mut t = u.w.db.begin();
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
    let v = verify(&hier, &t).unwrap();
    assert!(v.buffers >= 2, "{v:?}");
    let d = t.design();
    // One new output port on `m1`, named like its net, bound to a new net.
    let fresh: Vec<PortId> = (0..d.ports.len())
        .map(PortId::new)
        .filter(|&q| {
            d.ports.is_alive(q) && d.name(*d.ports.name.get(q.raw())).starts_with("sc_hfn")
        })
        .collect();
    assert_eq!(fresh.len(), 1);
    let q = fresh[0];
    assert_eq!(*d.ports.module.get(q.raw()), u.m1);
    assert_eq!(*d.ports.dir.get(q.raw()), PortDir::Output);
    let m = d.ports.net_of(q).unwrap();
    assert_ne!(m, u.n1);
    assert_eq!(d.net_name(m), d.name(*d.ports.name.get(q.raw())));
    // The old ports stay on `n1`; its load is the driver's limit of 4 fF at most: one buffer.
    assert_eq!(hier.ports_of(u.n1).len(), 2);
    assert_eq!(d.ports.net_of(hier.ports_of(u.n1)[0]), Some(u.n1));
    // The old nets of the sinks are empty; the instance pin of the new port feeds the tree.
    assert_eq!(leaf_loads(d, u.a), 0);
    assert_eq!(leaf_loads(d, u.b), 0);
    let newpin = d
        .pins_of(u.c1)
        .into_iter()
        .find(|&p| d.name(*d.pins.port.get(p.raw())).starts_with("sc_hfn"))
        .unwrap();
    let outer = (*d.pins.net.get(newpin.raw())).unwrap();
    assert_eq!(*d.nets.parent.get(outer.raw()), u.top);
    // Limits: every net of `top` with a driver and `m1` holds at most 8 fF (4 for `y`).
    for n in 0..d.nets.len() {
        let id = NetId::new(n);
        if !d.nets.is_alive(id) {
            continue;
        }
        let module = *d.nets.parent.get(n);
        let loads = leaf_loads(d, id) as f64;
        let limit = if id == u.n1 { 4.0 } else { 8.0 };
        assert!(
            loads <= limit,
            "net {} of module {module}: {loads} fF above {limit}",
            d.net_name(n)
        );
    }
    // The stage in `m1` that feeds the new port: the buffer input is on `n1`.
    assert_eq!(leaf_loads(d, u.n1), 1);
}

/// Without the knob no port is made: the loads behind each port are pulled to the driver, a
/// buffer in `top` next to it driving each net, and the driver serves the two buffer inputs.
#[test]
fn without_the_knob_each_port_gets_a_buffer_at_the_driver() {
    let mut u = two_ports(5);
    let b = run_builder(&mut u, false, 4.0);
    assert_eq!(count("OPT0024", &b), 0, "{:?}", b.notes);
    assert_eq!(b.plan.punches.len(), 0);
    let mut reads: Vec<NetId> = b
        .plan
        .buffers
        .iter()
        .filter(|x| x.module == u.top)
        .filter_map(|x| match x.input {
            NetRef::Existing(n) => Some(n),
            NetRef::New(_) => None,
        })
        .collect();
    reads.sort_unstable();
    assert_eq!(reads, vec![u.a, u.b], "{:?}", b.plan.buffers);
    assert_eq!(b.root_load_ff, 2.0);
}

#[test]
fn the_top_cannot_get_a_port() {
    // `top` of the module has no instance: no parent instance is given.
    let u = two_ports(5);
    let snap = u.w.db.snapshot();
    let hier = Hier::new(&snap.design, &u.w.libs).unwrap();
    let segs = hier.segments(u.n1).unwrap();
    let at = |_| Point { x: 0, y: 0 };
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    let input = input_of(&u.w, &segs, &at, 1.0, Some(driver(4.0)), knobs(), &m);
    let b = build_net(&input).unwrap();
    // No port; the loads are pulled to the driver instead: a buffer in `top` on each net.
    assert_eq!(b.plan.punches.len(), 0);
    let mut reads: Vec<NetId> = b
        .plan
        .buffers
        .iter()
        .filter(|x| x.module == u.top)
        .filter_map(|x| match x.input {
            NetRef::Existing(n) => Some(n),
            NetRef::New(_) => None,
        })
        .collect();
    reads.sort_unstable();
    assert_eq!(reads, vec![u.a, u.b], "{:?}", b.plan.buffers);
    assert_eq!(count("OPT0032", &b), 0, "{:?}", b.notes);
    assert_eq!(b.root_load_ff, 2.0);
}

/// Hand-made punch edits on `two_ports(5)`, with a way to spoil each.
struct Spoil {
    from: Option<NetId>,
    port_dir: PortDir,
    on_top: bool,
    bind_to: Option<NetId>,
    extra_pin: bool,
}

impl Default for Spoil {
    fn default() -> Spoil {
        Spoil {
            from: None,
            port_dir: PortDir::Output,
            on_top: false,
            bind_to: None,
            extra_pin: false,
        }
    }
}

fn manual(sp: &Spoil) -> Result<Verified, Diagnostic> {
    let mut u = two_ports(5);
    let libs = u.w.libs.clone();
    let before = u.w.db.snapshot().design;
    let hier = Hier::new(&before, &libs).unwrap();
    let mut t = u.w.db.begin();
    let module = if sp.on_top { u.top } else { u.m1 };
    let m = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", module).unwrap();
    let b = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", u.top).unwrap();
    let src = sp.from.unwrap_or(if sp.on_top { u.a } else { u.n1 });
    inst(&libs, &mut t, module, "g0", "BUF1", &[("A", src), ("X", m)]);
    let q = t.add_port(module, "sc_hfn0", None, sp.port_dir).unwrap();
    t.connect_port(q, Some(sp.bind_to.unwrap_or(m))).unwrap();
    if !sp.on_top {
        let pin = t.add_pin(u.c1, "sc_hfn0").unwrap();
        t.connect(pin, Some(b)).unwrap();
    }
    if sp.extra_pin {
        t.add_pin(u.c1, "other_pin").unwrap();
    }
    for i in 0..5 {
        let s = inst_named(&before, &format!("s{i}"));
        t.connect(pin_of(&before, s, "A"), Some(b)).unwrap();
    }
    let _ = u.y;
    verify(&hier, &t)
}

fn expect(e: &Diagnostic, check: &str, parts: &[&str]) {
    assert_eq!(e.code().as_str(), "OPT0004", "{}", e.message);
    assert_eq!(e.payload["check"], check, "{}", e.message);
    for p in parts {
        assert!(e.message.contains(p), "`{p}` not in: {}", e.message);
    }
}

#[test]
fn a_hand_made_punch_passes() {
    let v = manual(&Spoil::default()).unwrap();
    assert_eq!((v.buffers, v.moved), (1, 5));
}

#[test]
fn a_punched_port_off_the_path_of_the_net_is_refused() {
    // The buffer reads `other`, driven by `z`, not by `y`: the sinks come from `y`.
    let u = two_ports(5);
    let e = manual(&Spoil {
        from: Some(u.other),
        ..Spoil::default()
    })
    .unwrap_err();
    // Net ids are those of a fresh world with the same construction.
    expect(&e, "c", &["is now driven by", "not on its old net"]);
}

#[test]
fn a_punched_port_on_the_top_is_refused() {
    let e = manual(&Spoil {
        on_top: true,
        ..Spoil::default()
    })
    .unwrap_err();
    expect(&e, "f", &["the top or has no instance"]);
}

#[test]
fn a_new_port_bound_to_an_old_net_is_refused() {
    let u = two_ports(5);
    let e = manual(&Spoil {
        bind_to: Some(u.n1),
        ..Spoil::default()
    })
    .unwrap_err();
    expect(&e, "f", &["not bound to a new net of its module"]);
}

#[test]
fn an_input_port_on_a_net_a_buffer_drives_is_refused() {
    let e = manual(&Spoil {
        port_dir: PortDir::Input,
        ..Spoil::default()
    })
    .unwrap_err();
    expect(&e, "f", &["the port is not the only driver of net"]);
}

#[test]
fn a_new_bidirectional_port_is_refused() {
    let e = manual(&Spoil {
        port_dir: PortDir::Inout,
        ..Spoil::default()
    })
    .unwrap_err();
    expect(&e, "f", &["not a scalar input or output"]);
}

#[test]
fn a_pin_that_no_port_stands_for_is_refused() {
    let e = manual(&Spoil {
        extra_pin: true,
        ..Spoil::default()
    })
    .unwrap_err();
    expect(&e, "a", &["no new port of its module stands for"]);
}

/// A module that a block with two occurrences reaches is guarded: the database refuses the
/// port (`DB0021`) before the self-check is asked.
#[test]
fn a_guarded_module_refuses_the_port() {
    let mut u = two_ports(5);
    let mut t = u.w.db.begin();
    // A block that occurs twice is guarded: `m1` has the instance `c1` and now a second one.
    t.add_inst(
        craft_db::ROOT_SCOPE,
        "c2",
        u.top,
        craft_db::MasterRef::Module(u.m1),
    )
    .unwrap();
    set_block(&mut t, "m1").unwrap();
    let _ = t.commit("block");
    let libs = u.w.libs.clone();
    let before = u.w.db.snapshot().design;
    let plan = BufferPlan {
        net: None,
        nets: vec![u.m1, u.top],
        buffers: vec![NewBuffer {
            module: u.m1,
            cell: cell(&libs, "BUF1"),
            at: Point { x: 0, y: 0 },
            input: NetRef::Existing(u.n1),
            output: NetRef::New(0),
        }],
        moves: vec![PinMove {
            pin: pin_of(&before, inst_named(&before, "s0"), "A"),
            to: NetRef::New(1),
        }],
        punches: vec![Punch {
            module: u.m1,
            inst: u.c1,
            net: 0,
            outer: 1,
            input: false,
        }],
        port_moves: Vec::new(),
    };
    let mut names = Names::scan(&before, &[u.top, u.m1]);
    let mut t = u.w.db.begin();
    let e = apply(
        &mut t,
        &libs,
        &mut names,
        &[plan],
        &[],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap_err();
    assert!(e.message.contains("m1"), "{}", e.message);
    let _: ModuleId = u.m1;
}

/// Two ports whose nets in the parent have no load, and a third port that leads nowhere in the
/// design (a top-level load of 12 fF in the model): the fixed ports are above one stage, but
/// nothing behind the first two can move, so a new port would carry no load. The net is given
/// up and no port is made.
#[test]
fn ports_with_nothing_behind_them_get_no_new_port() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let a1 = t.add_net(craft_db::ROOT_SCOPE, "a1", top).unwrap();
    let a2 = t.add_net(craft_db::ROOT_SCOPE, "a2", top).unwrap();
    let n1 = t.add_net(craft_db::ROOT_SCOPE, "n1", m1).unwrap();
    let i1 = t.add_net(craft_db::ROOT_SCOPE, "i1", m1).unwrap();
    for q in ["q1", "q2", "q4"] {
        port(&mut t, m1, q, PortDir::Output, n1);
    }
    inst(&w.libs, &mut t, m1, "y", "INV1", &[("A", i1), ("Y", n1)]);
    sub(&mut t, top, "c1", m1, &[("q1", a1), ("q2", a2)]);
    let _ = t.commit("empty ports");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(n1).unwrap();
    let at = |_| Point { x: 0, y: 0 };
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    let mut input = input_of(&w, &segs, &at, 1.0, Some(driver(4.0)), knobs(), &m);
    input.segments[0].parent_inst = hier.parent_inst(m1);
    // The ports are in ID order: q1, q2, q4; `q4` has no pin net on the instance.
    input.segments[0].port_loads[2] = (12.0, 12.0);
    let b = build_net(&input).unwrap();
    assert_eq!(b.plan.punches.len(), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0032", &b), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0024", &b), 1, "{:?}", b.notes);
    // The net is built around the fixed loads, and the message names why no
    // port was made, port by port.
    let msg = &b.notes[0].message;
    for want in [
        "0 of the ports lead to segments of the parent module that can move, fewer than two \
         (1 port(s): leads nowhere in the design)",
        "they stay on the net over the limit and the tree is built around them",
    ] {
        assert!(msg.contains(want), "{want}: {msg}");
    }
}

/// The same module with five more sinks on the net inside `m1`: the fixed loads are over one
/// stage and stay on the net as they are (`OPT0024`), and the sinks still get their buffers,
/// so the net is not left without a tree. The plan passes the self-check.
#[test]
fn fixed_loads_over_a_stage_do_not_leave_the_sinks_unbuffered() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let a1 = t.add_net(craft_db::ROOT_SCOPE, "a1", top).unwrap();
    let a2 = t.add_net(craft_db::ROOT_SCOPE, "a2", top).unwrap();
    let n1 = t.add_net(craft_db::ROOT_SCOPE, "n1", m1).unwrap();
    let i1 = t.add_net(craft_db::ROOT_SCOPE, "i1", m1).unwrap();
    for q in ["q1", "q2", "q4"] {
        port(&mut t, m1, q, PortDir::Output, n1);
    }
    inst(&w.libs, &mut t, m1, "y", "INV1", &[("A", i1), ("Y", n1)]);
    for k in 0..5 {
        inst(&w.libs, &mut t, m1, &format!("s{k}"), "INV1", &[("A", n1)]);
    }
    sub(&mut t, top, "c1", m1, &[("q1", a1), ("q2", a2)]);
    let _ = t.commit("fixed loads and sinks");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(n1).unwrap();
    let at = |_| Point { x: 0, y: 0 };
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    let mut input = input_of(&w, &segs, &at, 1.0, Some(driver(4.0)), knobs(), &m);
    input.segments[0].parent_inst = hier.parent_inst(m1);
    input.segments[0].port_loads[2] = (12.0, 12.0);
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0024", &b), 1, "{:?}", b.notes);
    assert!(
        !b.plan.buffers.is_empty(),
        "the five sinks get a buffer: {:?}",
        b.notes
    );
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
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

/// `top` drives `a` (driver `g0` at the origin) into the input port `i` of `c1` (module `m1`,
/// one sink `s0` at the origin); `n` leaves `m1` through `q1` and `q2` to `a1` and `a2` of
/// `top`, each with two sinks next to each other, at x = 100,000 and x = -100,000. Built with
/// repeaters for at most `dp_sinks` terminals.
struct Spread {
    w: World,
    top: ModuleId,
    m1: ModuleId,
    a: NetId,
    b: sc_opt::NetBuild,
}

fn spread(dp_sinks: usize) -> Spread {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let i0 = t.add_net(craft_db::ROOT_SCOPE, "in", top).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let (a1, a2) = (
        t.add_net(craft_db::ROOT_SCOPE, "a1", top).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "a2", top).unwrap(),
    );
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", m1).unwrap();
    port(&mut t, m1, "i", PortDir::Input, n);
    port(&mut t, m1, "q1", PortDir::Output, n);
    port(&mut t, m1, "q2", PortDir::Output, n);
    inst(&w.libs, &mut t, top, "g0", "INV1", &[("A", i0), ("Y", a)]);
    inst(&w.libs, &mut t, m1, "s0", "INV1", &[("A", n)]);
    for i in 0..2 {
        inst(&w.libs, &mut t, top, &format!("r{i}"), "INV1", &[("A", a1)]);
        inst(&w.libs, &mut t, top, &format!("l{i}"), "INV1", &[("A", a2)]);
    }
    let c1 = sub(&mut t, top, "c1", m1, &[("i", a), ("q1", a1), ("q2", a2)]);
    let _ = t.commit("spread");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(a).unwrap();
    let (k1, k2, kn) = (seg_of(&segs, a1), seg_of(&segs, a2), seg_of(&segs, n));
    let at = move |k: usize, i: usize| {
        let x = 10 * i32::try_from(i).unwrap();
        if k == k1 {
            Point {
                x: 100_000 + x,
                y: 0,
            }
        } else if k == k2 {
            Point {
                x: -100_000 - x,
                y: 0,
            }
        } else {
            Point { x: 0, y: 0 }
        }
    };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn_ = knobs();
    kn_.step_dbu = 20_000;
    kn_.dp_sinks = dp_sinks;
    let mut input = input_at(&w, &segs, Point { x: 0, y: 0 }, &at, kn_, &m);
    input.segments[kn].parent_inst = Some(c1);
    let b = build_net(&input).unwrap();
    Spread { w, top, m1, a, b }
}

fn spread_places() -> [(&'static str, Point); 5] {
    [
        ("s0", Point { x: 0, y: 0 }),
        ("r0", Point { x: 100_000, y: 0 }),
        ("r1", Point { x: 100_010, y: 0 }),
        ("l0", Point { x: -100_000, y: 0 }),
        ("l1", Point { x: -100_010, y: 0 }),
    ]
}

/// The loads behind the two ports are too far apart for one stage at their centroid, so a
/// level of the punch cannot reduce them; the repeaters bring them to the centroid, and one
/// port is punched. The plan applies, passes the self-check, and every stage, through the new
/// port, meets its limit.
#[test]
fn a_punch_bridges_far_loads_with_repeaters() {
    let mut s = spread(64);
    let b = s.b.clone();
    assert_eq!(b.plan.punches.len(), 1, "{:?}", b.notes);
    assert_eq!(count("OPT0032", &b), 1, "{:?}", b.notes);
    assert_eq!(count("OPT0018", &b), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0024", &b), 0, "{:?}", b.notes);
    let msg = &b
        .notes
        .iter()
        .find(|n| n.code().as_str() == "OPT0032")
        .unwrap()
        .message;
    assert!(
        msg.contains(
            "one new port takes the 2 fixed port boundaries (4 fF of pin load); their 4 loads"
        ),
        "{msg}"
    );
    // One level makes the two pair buffers, the repeaters add two more levels on each side, and
    // the buffer of the new port is one more.
    assert!(msg.contains("2 terminals after 3 levels"), "{msg}");
    assert_eq!(b.levels, 4);
    // The pair buffers and their repeaters are in `top`, the buffer of the new port in `m1`.
    assert!(
        b.plan.buffers.iter().filter(|x| x.module == s.top).count() >= 4,
        "{:?}",
        b.plan.buffers
    );
    assert!(
        b.plan.buffers.iter().any(|x| x.module == s.m1),
        "{:?}",
        b.plan.buffers
    );
    let (top, m1) = (s.top, s.m1);
    applies_with(
        &mut s.w,
        &b,
        &[top, m1],
        Point { x: 0, y: 0 },
        &spread_places(),
        true,
    );
}

/// A punch that fails after its levels changed the plan leaves no trace when the net goes on.
/// With repeaters for one terminal only, the two pair buffers of the punch are too many for
/// them, so no port is made (`OPT0018`, with the reason of the repeaters). The loads are then
/// pulled to the entry of `m1` one by one, from the roots the punch gave back: the plan
/// applies, passes the self-check, and every stage meets its limit.
#[test]
fn a_failed_punch_leaves_the_plan_as_it_was() {
    let mut s = spread(1);
    let b = s.b.clone();
    assert_eq!(b.plan.punches.len(), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0018", &b), 1, "{:?}", b.notes);
    assert_eq!(count("OPT0024", &b), 0, "{:?}", b.notes);
    assert!(
        b.notes[0].message.contains(
            "the 4 loads behind the fixed ports, 2 terminals after 1 levels, are too far apart \
             for one stage of `BUF2` and the repeaters could not bridge them: 2 terminals are \
             more than `opt.buffer.dp_sinks` = 1, so the new port was not made"
        ),
        "{:?}",
        b.notes
    );
    // Every buffer is in `top`: per side a pair buffer, one repeater and a buffer at the entry
    // of `m1`, and one at the driver for `c1` (`s0` and the two buffer inputs, whose pins lie
    // `IN_OFF` from the origin, are 3.06 fF against the 3 fF of the driver); none of the punch.
    assert_eq!(b.plan.buffers.len(), 7, "{:?}", b.plan.buffers);
    assert_eq!(
        b.plan
            .buffers
            .iter()
            .filter(|x| x.input == NetRef::Existing(s.a))
            .count(),
        1,
        "{:?}",
        b.plan.buffers
    );
    assert!(
        b.plan.buffers.iter().all(|x| x.module == s.top),
        "{:?}",
        b.plan.buffers
    );
    let (top, m1) = (s.top, s.m1);
    applies(
        &mut s.w,
        &b,
        &[top, m1],
        Point { x: 0, y: 0 },
        &spread_places(),
    );
}
