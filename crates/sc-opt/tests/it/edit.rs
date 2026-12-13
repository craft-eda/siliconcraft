//! `apply` and `verify` on hand designs: the edits that pass.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    clippy::similar_names,
    reason = "test code"
)]

use sc_db::Op;
use sc_opt::{
    BufferPlan, Hier, Names, NetRef, NewBuffer, PinMove, ResizePlan, Verified, apply, verify,
};

use crate::common::{cell, flat, origin, pin_of, up};

fn plain(f: &crate::common::Flat, moved: &[usize]) -> (BufferPlan, sc_db::Snapshot) {
    let snap = f.w.db.snapshot();
    let buf = NewBuffer {
        module: f.top,
        cell: cell(&f.w.libs, "BUF1"),
        at: origin(),
        input: NetRef::Existing(f.a),
        output: NetRef::New(0),
    };
    let moves = moved
        .iter()
        .map(|&i| PinMove {
            pin: pin_of(&snap.design, f.sinks[i], "A"),
            to: NetRef::New(0),
        })
        .collect();
    (
        BufferPlan {
            net: None,
            punches: Vec::new(),
            nets: vec![f.top],
            buffers: vec![buf],
            moves,
        },
        snap,
    )
}

/// A 3-sink net: the buffer takes two sinks, the third stays on the driver's net.
#[test]
fn a_buffer_takes_two_of_three_sinks() {
    let mut f = flat();
    let (plan, snap) = plain(&f, &[0, 1]);
    let hier = Hier::new(&snap.design, &f.w.libs).unwrap();
    let mut names = Names::scan(&snap.design, &[f.top]);
    let mut t = f.w.db.begin();
    let done = apply(
        &mut t,
        &f.w.libs,
        &mut names,
        &[plan],
        &[],
        sc_db::InstOrigin::Repair,
        &sc_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    assert_eq!(
        verify(&hier, &t).unwrap(),
        Verified {
            buffers: 1,
            moved: 2,
            resized: 0,
            swapped: 0,
        }
    );
    assert_eq!(done.moved, 2);
    assert_eq!(done.buffers.len(), 1);
    let (buf, at) = done.buffers[0];
    assert_eq!(at, origin());
    let _ = t.commit("buffer");
    let d = f.w.db.snapshot().design;
    // Names: the driver is `g7`, so the first free instance name is `g8`.
    assert_eq!(f.w.db.name(*d.insts.name.get(buf.raw())), "g8");
    let new = done.nets[0];
    assert_eq!(f.w.db.name(*d.nets.name.get(new.raw())), "sc_hfn0");
    // The buffer reads `a` and drives the new net; two sinks moved, one stayed.
    assert_eq!(*d.pins.net.get(pin_of(&d, buf, "A").raw()), Some(f.a));
    assert_eq!(*d.pins.net.get(pin_of(&d, buf, "X").raw()), Some(new));
    for (i, want) in [(0, new), (1, new), (2, f.a)] {
        assert_eq!(
            *d.pins.net.get(pin_of(&d, f.sinks[i], "A").raw()),
            Some(want)
        );
    }
    // The driver pin did not move.
    assert_eq!(*d.pins.net.get(pin_of(&d, f.drv, "Y").raw()), Some(f.a));
}

/// Names go above the highest index in the module, also when the clash is a net or a port, and
/// a bus bit is never the base of a new net name.
#[test]
fn names_skip_what_the_module_has_and_nets_are_scalar() {
    let mut f = flat();
    let mut t = f.w.db.begin();
    // `a[3]` is a bus bit; a net `g9` and an instance `sc_hfn4` share the namespace.
    let bus = t.add_net_bit("a", Some(3), f.top).unwrap();
    t.add_net("g9", f.top).unwrap();
    t.add_net("sc_hfn1", f.top).unwrap();
    let _ = crate::common::inst(&f.w.libs, &mut t, f.top, "sc_hfn4", "INV1", &[("A", bus)]);
    let _ = t.commit("names");
    let (plan, snap) = plain(&f, &[0]);
    let mut names = Names::scan(&snap.design, &[f.top, f.top]);
    let mut t = f.w.db.begin();
    let done = apply(
        &mut t,
        &f.w.libs,
        &mut names,
        &[plan.clone(), plan],
        &[],
        sc_db::InstOrigin::Repair,
        &sc_db::dont_touch::DontTouch::none(),
    );
    let done = done.unwrap();
    let _ = t.commit("buffer");
    let d = f.w.db.snapshot().design;
    let inst_names: Vec<_> = done
        .buffers
        .iter()
        .map(|(i, _)| f.w.db.name(*d.insts.name.get(i.raw())).to_owned())
        .collect();
    assert_eq!(inst_names, ["g10", "g11"]);
    let net_names: Vec<_> = done
        .nets
        .iter()
        .map(|n| {
            (
                f.w.db.name(*d.nets.name.get(n.raw())).to_owned(),
                d.nets.bit_of(*n),
            )
        })
        .collect();
    assert_eq!(
        net_names,
        [("sc_hfn5".to_owned(), None), ("sc_hfn6".to_owned(), None)]
    );
}

/// The upward case: the driver pin moves to a new net that feeds a buffer driving the net bound
/// to the port. No operation touches a port.
#[test]
fn the_upward_insert_keeps_the_port_net() {
    let mut u = up();
    let snap = u.w.db.snapshot();
    let hier = Hier::new(&snap.design, &u.w.libs).unwrap();
    let y_pin = pin_of(&snap.design, u.y, "Y");
    let plan = BufferPlan {
        net: None,
        punches: Vec::new(),
        nets: vec![u.m1],
        buffers: vec![NewBuffer {
            module: u.m1,
            cell: cell(&u.w.libs, "BUF1"),
            at: origin(),
            input: NetRef::New(0),
            output: NetRef::Existing(u.n1),
        }],
        moves: vec![
            PinMove {
                pin: y_pin,
                to: NetRef::New(0),
            },
            PinMove {
                pin: pin_of(&snap.design, u.local, "A"),
                to: NetRef::New(0),
            },
        ],
    };
    let mut names = Names::scan(&snap.design, &[u.m1]);
    let mut t = u.w.db.begin();
    let done = apply(
        &mut t,
        &u.w.libs,
        &mut names,
        &[plan],
        &[],
        sc_db::InstOrigin::Repair,
        &sc_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    assert!(
        !t.ops()
            .unwrap()
            .iter()
            .any(|o| matches!(o, Op::ConnectPort { .. })),
        "{:?}",
        t.ops()
    );
    assert_eq!(
        verify(&hier, &t).unwrap(),
        Verified {
            buffers: 1,
            moved: 2,
            resized: 0,
            swapped: 0,
        }
    );
    let _ = t.commit("upward");
    let d = u.w.db.snapshot().design;
    let new = done.nets[0];
    assert_eq!(d.ports.net_of(u.q), Some(u.n1), "the port keeps its net");
    assert_eq!(*d.pins.net.get(y_pin.raw()), Some(new));
    let (buf, _) = done.buffers[0];
    assert_eq!(*d.pins.net.get(pin_of(&d, buf, "A").raw()), Some(new));
    assert_eq!(*d.pins.net.get(pin_of(&d, buf, "X").raw()), Some(u.n1));
    assert_eq!(*d.pins.net.get(pin_of(&d, u.c1, "q").raw()), Some(u.a));
}

/// A resize that keeps pins, functions and sequential behaviour passes.
#[test]
fn a_resize_to_the_same_function_passes() {
    let mut f = flat();
    let snap = f.w.db.snapshot();
    let hier = Hier::new(&snap.design, &f.w.libs).unwrap();
    let r = ResizePlan {
        inst: f.drv,
        from: cell(&f.w.libs, "INV1"),
        to: cell(&f.w.libs, "INV2"),
    };
    let mut names = Names::scan(&snap.design, &[]);
    let mut t = f.w.db.begin();
    let done = apply(
        &mut t,
        &f.w.libs,
        &mut names,
        &[],
        &[r],
        sc_db::InstOrigin::Repair,
        &sc_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    assert_eq!(done.resized, 1);
    assert_eq!(
        verify(&hier, &t).unwrap(),
        Verified {
            buffers: 0,
            moved: 0,
            resized: 1,
            swapped: 0,
        }
    );
    let _ = t.commit("resize");
    let d = f.w.db.snapshot().design;
    assert_eq!(
        *d.insts.master.get(f.drv.raw()),
        sc_db::MasterRef::LibCell(cell(&f.w.libs, "INV2"))
    );
}

/// A failed `apply` leaves the epoch: the caller drops the transaction.
#[test]
fn a_failed_apply_leaves_the_epoch() {
    let mut f = flat();
    let (mut plan, snap) = plain(&f, &[0]);
    plan.moves[0].to = NetRef::New(5);
    let mut names = Names::scan(&snap.design, &[f.top]);
    let before = f.w.db.snapshot();
    let mut t = f.w.db.begin();
    let e = apply(
        &mut t,
        &f.w.libs,
        &mut names,
        &[plan],
        &[],
        sc_db::InstOrigin::Repair,
        &sc_db::dont_touch::DontTouch::none(),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0025");
    assert!(e.message.contains("new net 5"), "{}", e.message);
    drop(t);
    let after = f.w.db.snapshot();
    assert_eq!(after.epoch, before.epoch);
    assert!(after.design.content_eq(&before.design));
}

/// A resize whose instance has another cell than the plan says is refused by `apply`.
#[test]
fn a_resize_from_the_wrong_cell_is_refused() {
    let mut f = flat();
    let snap = f.w.db.snapshot();
    let r = ResizePlan {
        inst: f.drv,
        from: cell(&f.w.libs, "INV2"),
        to: cell(&f.w.libs, "INV1"),
    };
    let mut names = Names::scan(&snap.design, &[]);
    let mut t = f.w.db.begin();
    let e = apply(
        &mut t,
        &f.w.libs,
        &mut names,
        &[],
        &[r],
        sc_db::InstOrigin::Repair,
        &sc_db::dont_touch::DontTouch::none(),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0025");
    assert!(e.message.contains("expects cell"), "{}", e.message);
}

/// A plan that puts an inverter in as a buffer is `OPT0027`.
#[test]
fn an_inverter_in_a_plan_is_opt0027() {
    let mut f = flat();
    let (mut plan, snap) = plain(&f, &[0]);
    plan.buffers[0].cell = cell(&f.w.libs, "INV1");
    let mut names = Names::scan(&snap.design, &[f.top]);
    let mut t = f.w.db.begin();
    let e = apply(
        &mut t,
        &f.w.libs,
        &mut names,
        &[plan],
        &[],
        sc_db::InstOrigin::Repair,
        &sc_db::dont_touch::DontTouch::none(),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0027");
    assert!(e.message.contains("INV1"), "{}", e.message);
}

/// Plans go in net ID order: a plan for a lower net after a higher one is `OPT0025`.
#[test]
fn plans_out_of_net_order_are_opt0025() {
    let mut f = flat();
    let (mut plan, snap) = plain(&f, &[0]);
    let mut second = plan.clone();
    plan.net = Some(sc_core::id::NetId::new(5));
    second.net = Some(sc_core::id::NetId::new(3));
    let mut names = Names::scan(&snap.design, &[f.top]);
    let mut t = f.w.db.begin();
    let e = apply(
        &mut t,
        &f.w.libs,
        &mut names,
        &[plan, second],
        &[],
        sc_db::InstOrigin::Repair,
        &sc_db::dont_touch::DontTouch::none(),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0025");
    assert!(e.message.contains("net ID order"), "{}", e.message);
}

/// A module whose names were not scanned is `OPT0026`, not the code of a bad plan.
#[test]
fn an_unscanned_module_is_opt0026() {
    let mut f = flat();
    let (plan, snap) = plain(&f, &[0]);
    let mut names = Names::scan(&snap.design, &[]);
    let mut t = f.w.db.begin();
    let e = apply(
        &mut t,
        &f.w.libs,
        &mut names,
        &[plan],
        &[],
        sc_db::InstOrigin::Repair,
        &sc_db::dont_touch::DontTouch::none(),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0026");
}

/// A plan or a resize that changes a `dont_touch` object is refused by `apply` (`OPT0091`) and
/// the transaction is left for the caller to drop.
#[test]
fn apply_refuses_a_marked_instance_and_a_marked_net() {
    use sc_db::dont_touch::DontTouch;
    let mut f = flat();
    let snap = f.w.db.snapshot();
    let r = ResizePlan {
        inst: f.drv,
        from: cell(&f.w.libs, "INV1"),
        to: cell(&f.w.libs, "INV2"),
    };
    let mut dt = DontTouch::none();
    dt.set_inst(f.drv, true);
    let mut names = Names::scan(&snap.design, &[]);
    let mut t = f.w.db.begin();
    let e = apply(
        &mut t,
        &f.w.libs,
        &mut names,
        &[],
        &[r],
        sc_db::InstOrigin::Repair,
        &dt,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0091");
    assert!(
        e.message
            .starts_with("the edit plan changes the dont_touch instance `"),
        "{}",
        e.message
    );
    drop(t);
    // A buffer that moves a pin off a marked net.
    let (plan, snap) = plain(&f, &[0, 1]);
    let net = (*snap.design.pins.net.get(plan.moves[0].pin.raw())).unwrap();
    let mut dt = DontTouch::none();
    dt.set_net(net, true);
    let mut names = Names::scan(&snap.design, &[f.top]);
    let mut t = f.w.db.begin();
    let e = apply(
        &mut t,
        &f.w.libs,
        &mut names,
        &[plan],
        &[],
        sc_db::InstOrigin::Repair,
        &dt,
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0091");
    assert!(
        e.message
            .starts_with("the edit plan changes the dont_touch net `"),
        "{}",
        e.message
    );
}

/// The guard leaves out what touches a marked net or resizes a marked instance and names each
/// object once, instances before nets; a pin of a marked instance may move.
#[test]
fn the_guard_filters_plans_and_notes_each_object_once() {
    use sc_db::dont_touch::DontTouch;
    use sc_opt::{Fix, Guard};
    let f = flat();
    let (plan, snap) = plain(&f, &[0, 1]);
    let net = (*snap.design.pins.net.get(plan.moves[0].pin.raw())).unwrap();
    let sink = *snap.design.pins.inst.get(plan.moves[1].pin.raw());
    let r = ResizePlan {
        inst: sink,
        from: cell(&f.w.libs, "INV1"),
        to: cell(&f.w.libs, "INV2"),
    };
    // A marked sink: its pin moves, the instance is as it was, so the plan passes; its resize
    // does not.
    let mut dt = DontTouch::none();
    dt.set_inst(sink, true);
    let mut g = Guard::new(&snap.design, &dt);
    assert_eq!(
        g.plans(std::slice::from_ref(&plan), Fix::Buffer),
        vec![plan.clone()]
    );
    assert!(g.resizes(&[r]).is_empty());
    assert_eq!(g.blocked().len(), 1);
    // A marked net: the plan is left out, twice or once, the object is named once.
    dt.set_net(net, true);
    let mut g = Guard::new(&snap.design, &dt);
    assert!(
        g.plans(&[plan.clone(), plan.clone()], Fix::Buffer)
            .is_empty()
    );
    assert!(g.resizes(&[r]).is_empty());
    let b = g.finish();
    assert_eq!(b.len(), 2);
    let notes = b.diagnostics("opt.test", &snap.design, &snap.design);
    assert_eq!(notes.len(), 2);
    assert!(notes.iter().all(|n| n.code().as_str() == "OPT0090"));
    assert!(
        notes[0].message.starts_with("`opt.test` left instance `"),
        "{}",
        notes[0].message
    );
    assert!(
        notes[0]
            .message
            .contains("it is marked don't-touch (keep or set_dont_touch), so no resize was made"),
        "{}",
        notes[0].message
    );
    assert!(
        notes[1].message.starts_with("`opt.test` left net `"),
        "{}",
        notes[1].message
    );
    assert!(
        notes[1].message.ends_with("so no buffer was made"),
        "{}",
        notes[1].message
    );
    let e = b.refusal("cts.build", &snap.design, &snap.design).unwrap();
    assert_eq!(e.code().as_str(), "OPT0092");
    assert!(
        e.message.contains("change 2 dont_touch objects"),
        "{}",
        e.message
    );
    // Nothing marked: the plans pass unchanged.
    let none = DontTouch::none();
    let mut g = Guard::new(&snap.design, &none);
    assert_eq!(
        g.plans(std::slice::from_ref(&plan), Fix::Buffer),
        vec![plan]
    );
    assert!(g.finish().is_empty());
}

/// A flat design with the record of one scope `u_core`, whose cells are named by their path.
fn scoped() -> (
    crate::common::World,
    sc_core::id::ModuleId,
    sc_core::id::NetId,
    [sc_core::id::InstId; 3],
) {
    use crate::common::{World, inst};
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let input = t.add_net("in", top).unwrap();
    let a = t.add_net("u_core/a", top).unwrap();
    inst(
        &w.libs,
        &mut t,
        top,
        "u_core/g7",
        "INV1",
        &[("A", input), ("Y", a)],
    );
    let sinks = [0, 1, 2].map(|i| {
        inst(
            &w.libs,
            &mut t,
            top,
            &format!("u_core/s{i}"),
            "INV1",
            &[("A", a)],
        )
    });
    let mut b = sc_db::hierarchy::TreeBuilder::default();
    for (path, name, parent) in [("", "", u32::MAX), ("u_core", "u_core", 0)] {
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
    t.set_extension(std::sync::Arc::new(rec)).unwrap();
    let _ = t.commit("design");
    (w, top, a, sinks)
}

/// A buffer on a net whose sinks are under `u_core` is named in that scope, with the next free
/// local number (the numbering counts `u_core/g7`), and a buffer of a plan with no sink pin of
/// the module stays in the top scope.
#[test]
fn a_buffer_for_sinks_under_a_scope_is_named_in_that_scope() {
    let (mut w, top, a, sinks) = scoped();
    let snap = w.db.snapshot();
    let moves: Vec<PinMove> = sinks[..2]
        .iter()
        .map(|&i| PinMove {
            pin: pin_of(&snap.design, i, "A"),
            to: NetRef::New(0),
        })
        .collect();
    let libs = w.libs.clone();
    let mk = |moves: Vec<PinMove>| BufferPlan {
        net: None,
        punches: Vec::new(),
        nets: vec![top],
        buffers: vec![NewBuffer {
            module: top,
            cell: cell(&libs, "BUF1"),
            at: origin(),
            input: NetRef::Existing(a),
            output: NetRef::New(0),
        }],
        moves,
    };
    let run = |db: &mut sc_db::Db, plan: BufferPlan| {
        let mut names = Names::scan(&db.snapshot().design, &[top]);
        let mut t = db.begin();
        let done = apply(
            &mut t,
            &libs,
            &mut names,
            &[plan],
            &[],
            sc_db::InstOrigin::Repair,
            &sc_db::dont_touch::DontTouch::none(),
        )
        .unwrap();
        let _ = t.commit("buffer");
        let d = db.snapshot().design;
        db.name(*d.insts.name.get(done.buffers[0].0.raw()))
            .to_owned()
    };
    assert_eq!(run(&mut w.db, mk(moves)), "u_core/g8");
    assert_eq!(run(&mut w.db, mk(Vec::new())), "g9");
}

/// The name of the buffer that `apply` makes for sinks with the given flat names, in a flat
/// design that records the scopes `scopes` (paths, parents first), and that moves the sinks in
/// the order `order`.
fn buffer_name_for(scopes: &[&str], sinks: &[&str], order: &[usize]) -> String {
    use crate::common::{World, inst};
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let input = t.add_net("in", top).unwrap();
    let a = t.add_net("a", top).unwrap();
    inst(
        &w.libs,
        &mut t,
        top,
        "drv",
        "INV1",
        &[("A", input), ("Y", a)],
    );
    let ids: Vec<_> = sinks
        .iter()
        .map(|s| inst(&w.libs, &mut t, top, s, "INV1", &[("A", a)]))
        .collect();
    let mut b = sc_db::hierarchy::TreeBuilder::default();
    let mut rows: Vec<&str> = vec![""];
    rows.extend_from_slice(scopes);
    for path in &rows {
        let parent = if path.is_empty() {
            u32::MAX
        } else {
            let up = path.rsplit_once('/').map_or("", |(p, _)| p);
            u32::try_from(rows.iter().position(|r| *r == up).unwrap()).unwrap()
        };
        let name = path.rsplit('/').next().unwrap();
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
    t.set_extension(std::sync::Arc::new(rec)).unwrap();
    let _ = t.commit("design");
    let snap = w.db.snapshot();
    let moves: Vec<PinMove> = order
        .iter()
        .map(|&k| PinMove {
            pin: pin_of(&snap.design, ids[k], "A"),
            to: NetRef::New(0),
        })
        .collect();
    let plan = BufferPlan {
        net: None,
        punches: Vec::new(),
        nets: vec![top],
        buffers: vec![NewBuffer {
            module: top,
            cell: cell(&w.libs, "BUF1"),
            at: origin(),
            input: NetRef::Existing(a),
            output: NetRef::New(0),
        }],
        moves,
    };
    let mut names = Names::scan(&snap.design, &[top]);
    let mut t = w.db.begin();
    let done = apply(
        &mut t,
        &w.libs,
        &mut names,
        &[plan],
        &[],
        sc_db::InstOrigin::Repair,
        &sc_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    let _ = t.commit("buffer");
    let d = w.db.snapshot().design;
    w.db.name(*d.insts.name.get(done.buffers[0].0.raw()))
        .to_owned()
}

/// Sinks under `u_a/x` and `u_b/y` get a buffer in their common parent, the top, whatever the
/// order of the moves; sinks under two children of one scope get that scope; a sink in an
/// unrecorded scope counts as its nearest recorded ancestor.
#[test]
fn a_buffer_is_named_in_the_common_parent_scope_of_its_sinks() {
    let scopes = ["u_a", "u_a/x", "u_b", "u_b/y", "u_c", "u_c/p", "u_c/q"];
    let sinks = ["u_a/x/s0", "u_b/y/s1", "u_c/p/s2", "u_c/q/s3", "u_c/zz/s4"];
    for order in [[0, 1], [1, 0]] {
        assert_eq!(buffer_name_for(&scopes, &sinks, &order), "g0", "{order:?}");
    }
    for order in [[2, 3], [3, 2]] {
        assert_eq!(
            buffer_name_for(&scopes, &sinks, &order),
            "u_c/g0",
            "{order:?}"
        );
    }
    // An unrecorded `u_c/zz` is `u_c`; with a sink under `u_c/p` the common scope is `u_c`.
    for order in [[2, 4], [4, 2]] {
        assert_eq!(
            buffer_name_for(&scopes, &sinks, &order),
            "u_c/g0",
            "{order:?}"
        );
    }
    assert_eq!(buffer_name_for(&scopes, &sinks, &[0]), "u_a/x/g0");
}

/// A scope or leaf with an escaped bracket is one segment through the buffer naming.
#[test]
fn an_escaped_scope_name_is_kept_in_the_buffer_name() {
    let scopes = [r"gen_sram\[0\]", r"gen_sram\[0\]/u"];
    let sinks = [r"gen_sram\[0\]/u/s\[1\]", r"gen_sram\[0\]/u/s\[2\]"];
    assert_eq!(
        buffer_name_for(&scopes, &sinks, &[0, 1]),
        r"gen_sram\[0\]/u/g0"
    );
}
