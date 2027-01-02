//! The buffer plan of a net with loads in a child module (`engine::rebuf::plan`): the port of
//! the child reused when every load behind it is a load of the buffer, a new input port
//! otherwise, each one applied and checked by `verify`.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code"
)]

use craft_core::geom::Point;
use craft_core::id::{ModuleId, NetId, PinId};
use craft_core::names::NameLookup;
use craft_db::{Db, LibSet, PortDir, Txn};
use sc_opt::engine::buftree::{BufferOut, Item};
use sc_opt::engine::cross::{Across, Faults, Left};
use sc_opt::engine::rebuf::plan;
use sc_opt::{BufferPlan, Hier, Names, NetRef, apply, verify};

use crate::common::{World, cell, inst, pin_of, port, sub};

/// `top` has the driver `d` of `w`, the load `s0` and the instance `c1` of `m1`, whose port `p`
/// reads `w` and feeds the loads `x0`, `x1` and `x2` on `n` in `m1`. `e` drives `o`.
struct Hier2 {
    w: World,
    top: ModuleId,
    m1: ModuleId,
    net_w: NetId,
    net_o: NetId,
    /// The pins of the loads in the order `s0`, `x0`, `x1`, `x2`.
    loads: Vec<PinId>,
    /// The pin of `c1` that reads `w`.
    c1_p: PinId,
}

fn world() -> Hier2 {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let (a, net_w, net_o) = (
        t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "w", top).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "o", top).unwrap(),
    );
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", m1).unwrap();
    port(&mut t, m1, "p", PortDir::Input, n);
    inst(&w.libs, &mut t, top, "d", "INV1", &[("A", a), ("Y", net_w)]);
    inst(&w.libs, &mut t, top, "e", "INV1", &[("A", a), ("Y", net_o)]);
    inst(&w.libs, &mut t, top, "s0", "INV1", &[("A", net_w)]);
    for i in 0..3 {
        inst(&w.libs, &mut t, m1, &format!("x{i}"), "INV1", &[("A", n)]);
    }
    sub(&mut t, top, "c1", m1, &[("p", net_w)]);
    let _ = t.commit("hier");
    let d = w.db.snapshot().design;
    let by_name = |n: &str| {
        (0..d.insts.len())
            .map(craft_core::id::InstId::new)
            .find(|&i| d.inst_name(i) == n)
            .unwrap()
    };
    let loads = ["s0", "x0", "x1", "x2"]
        .iter()
        .map(|n| pin_of(&d, by_name(n), "A"))
        .collect();
    let c1_p = pin_of(&d, by_name("c1"), "p");
    Hier2 {
        w,
        top,
        m1,
        net_w,
        net_o,
        loads,
        c1_p,
    }
}

/// One buffer that drives the loads `of` (indices into `Hier2::loads`), planned as the
/// design-rule repair does (new ports allowed).
fn one_buffer(u: &Hier2, of: &[usize], faults: Faults) -> Option<BufferPlan> {
    buffer_with(u, of, faults, true).ok()
}

/// The same with the choice of the caller on new ports: the setup move allows none.
fn buffer_with(u: &Hier2, of: &[usize], faults: Faults, punches: bool) -> Result<BufferPlan, Left> {
    let snap = u.w.db.snapshot();
    let hier = Hier::new(&snap.design, &u.w.libs).unwrap();
    let sinks: Vec<Option<PinId>> = u.loads.iter().map(|&p| Some(p)).collect();
    let bufs = [BufferOut {
        size: 0,
        at: Point { x: 0, y: 0 },
        items: of.iter().map(|&k| Item::Load(k)).collect(),
    }];
    plan(
        Some(&Across {
            hier: &hier,
            faults,
            punches,
        }),
        &snap.design,
        u.net_w,
        &sinks,
        &bufs,
        &[cell(&u.w.libs, "BUF1")],
    )
}

/// Applies `p` in a transaction that the caller gets back, with the hierarchy of before.
fn applied<'a>(
    db: &'a mut Db,
    libs: &LibSet,
    modules: &[ModuleId],
    p: BufferPlan,
) -> (Txn<'a>, craft_db::Design) {
    let before = db.snapshot().design;
    let mut names = Names::scan(&before, modules);
    let mut t = db.begin();
    apply(
        &mut t,
        libs,
        &mut names,
        &[p],
        &[],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    (t, before)
}

#[test]
fn a_port_with_only_loads_of_the_buffer_behind_it_is_reused() {
    let mut u = world();
    let p = one_buffer(&u, &[0, 1, 2, 3], Faults::default()).unwrap();
    assert_eq!(p.punches, Vec::new());
    assert_eq!(p.buffers[0].module, u.top);
    assert_eq!(p.buffers[0].input, NetRef::Existing(u.net_w));
    // The pin of the instance moves to the output of the buffer; the loads in `m1` stay.
    assert_eq!(p.moves.len(), 2, "{:?}", p.moves);
    assert!(p.moves.iter().any(|m| m.pin == u.c1_p));
    let c1_p = u.c1_p;
    let (t, before) = applied(&mut u.w.db, &u.w.libs.clone(), &[u.top, u.m1], p);
    let hier = Hier::new(&before, &u.w.libs).unwrap();
    let v = verify(&hier, &t).unwrap();
    assert_eq!((v.buffers, v.moved), (1, 2));
    assert_ne!(*t.design().pins.net.get(c1_p.raw()), Some(u.net_w));
}

#[test]
fn a_port_with_other_loads_behind_it_gets_a_new_input_port() {
    let mut u = world();
    // `x2` is not a load of the buffer: the pin of `c1` must keep feeding it from `w`.
    let p = one_buffer(&u, &[0, 1, 2], Faults::default()).unwrap();
    assert_eq!(p.punches.len(), 1);
    assert!(p.punches[0].input);
    assert_eq!(p.punches[0].module, u.m1);
    assert!(p.moves.iter().all(|m| m.pin != u.c1_p));
    let (loads, m1) = (u.loads.clone(), u.m1);
    let (t, before) = applied(&mut u.w.db, &u.w.libs.clone(), &[u.top, u.m1], p);
    let hier = Hier::new(&before, &u.w.libs).unwrap();
    let v = verify(&hier, &t).unwrap();
    assert_eq!((v.buffers, v.moved), (1, 3));
    let d = t.design();
    let fresh: Vec<_> = (0..d.ports.len())
        .map(craft_core::id::PortId::new)
        .filter(|&q| {
            d.ports.is_alive(q) && d.name(*d.ports.name.get(q.raw())).starts_with("sc_hfn")
        })
        .collect();
    assert_eq!(fresh.len(), 1);
    // The index patched by the commit is the index built again.
    let delta = sc_opt::HierDelta::of(&before, d, t.ops());
    assert!(!delta.needs_rebuild());
    let mut idx = hier.into_index();
    assert!(idx.apply(&delta));
    let _ = t.commit("edit");
    let after = u.w.db.snapshot().design;
    let rebuilt = sc_opt::NetSegments::build(&after).unwrap();
    assert!(idx.same_as(&rebuilt, after.nets.len()));
    let d = &after;
    assert_eq!(*d.ports.dir.get(fresh[0].raw()), PortDir::Input);
    assert_eq!(*d.ports.module.get(fresh[0].raw()), m1);
    // `x0` is on the net of the new port, `x2` stays on the old one.
    let (n_x0, n_x2) = (
        d.pins.net.get(loads[1].raw()).unwrap(),
        d.pins.net.get(loads[3].raw()).unwrap(),
    );
    assert_eq!(d.ports.net_of(fresh[0]), Some(n_x0));
    assert_ne!(n_x0, n_x2);
}

/// A block keeps its ports: the plan that would punch a port into `m1` is refused when `m1` is
/// a block, and the plan that needs no port is still made.
#[test]
fn no_port_is_punched_into_a_block() {
    let mut u = world();
    assert!(one_buffer(&u, &[0, 1, 2], Faults::default()).is_some());
    let mut t = u.w.db.begin();
    craft_db::set_block(&mut t, "m1").unwrap();
    let _ = t.commit("block");
    assert_eq!(
        buffer_with(&u, &[0, 1, 2], Faults::default(), true),
        Err(Left::Block(u.m1))
    );
    // Every load of `m1` is a load of the buffer: the port is reused, none is added.
    let p = one_buffer(&u, &[0, 1, 2, 3], Faults::default()).unwrap();
    assert_eq!(p.punches, Vec::new());
}

#[test]
fn the_reuse_fault_punches_a_port_that_can_be_reused() {
    let u = world();
    let p = one_buffer(
        &u,
        &[0, 1, 2, 3],
        Faults {
            no_reuse: true,
            reuse_any: false,
            ..Faults::default()
        },
    )
    .unwrap();
    assert_eq!(p.punches.len(), 1);
}

/// The new input port reads a net that another driver drives: the walk from the loads in `m1`
/// does not end at the driver of `w`.
#[test]
fn a_new_input_port_fed_by_another_driver_is_refused() {
    let mut u = world();
    let p = one_buffer(&u, &[0, 1, 2], Faults::default()).unwrap();
    let net_o = u.net_o;
    let (mut t, before) = applied(&mut u.w.db, &u.w.libs.clone(), &[u.top, u.m1], p);
    let newpin = {
        let d = t.design();
        let c1 = *d.pins.inst.get(u.c1_p.raw());
        d.pins_of(c1)
            .into_iter()
            .find(|&q| d.name(*d.pins.port.get(q.raw())).starts_with("sc_hfn"))
            .unwrap()
    };
    // A buffer of the edit reads `o` (driven by `e`) and drives a new net, which the new pin
    // now reads.
    let (top, libs) = (u.top, u.w.libs.clone());
    let other = t.add_net(craft_db::ROOT_SCOPE, "zz", top).unwrap();
    inst(
        &libs,
        &mut t,
        top,
        "g9",
        "BUF1",
        &[("A", net_o), ("X", other)],
    );
    t.connect(newpin, Some(other)).unwrap();
    let hier = Hier::new(&before, &u.w.libs).unwrap();
    let e = verify(&hier, &t).unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0004", "{}", e.message);
    assert_eq!(e.payload["check"], "c", "{}", e.message);
    assert!(e.message.contains("not on its old net"), "{}", e.message);
}

/// The setup move asks for no new ports (the timer builds its topology again for each), and
/// gets the plan that reuses a port.
#[test]
fn a_caller_that_allows_no_new_port_gets_a_reused_port_and_no_punch() {
    let u = world();
    let p = buffer_with(&u, &[0, 1, 2, 3], Faults::default(), false).unwrap();
    assert_eq!(p.punches, Vec::new());
    assert!(p.moves.iter().any(|m| m.pin == u.c1_p));
}

#[test]
fn a_caller_that_allows_no_new_port_is_refused_a_plan_that_needs_one() {
    let u = world();
    assert_eq!(
        buffer_with(&u, &[0, 1, 2], Faults::default(), false).unwrap_err(),
        Left::Punch
    );
    // The same plan is made when new ports are allowed.
    assert_eq!(
        buffer_with(&u, &[0, 1, 2], Faults::default(), true)
            .unwrap()
            .punches
            .len(),
        1
    );
}
