//! `apply` and `verify` on hand designs: the edits that pass.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    clippy::similar_names,
    reason = "test code"
)]

use craft_core::id::InstId;
use craft_db::Op;
use sc_opt::{
    BufferPlan, Hier, Names, NetRef, NewBuffer, PinMove, ResizePlan, Verified, apply, verify,
};

use crate::common::{cell, flat, origin, pin_of, up};

fn plain(f: &crate::common::Flat, moved: &[usize]) -> (BufferPlan, craft_db::Snapshot) {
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
            port_moves: Vec::new(),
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
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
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
    assert_eq!(d.inst_name(buf), "g8");
    let new = done.nets[0];
    assert_eq!(d.net_name(new), "sc_hfn0");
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
    let bus = t
        .add_net_bit(craft_db::ROOT_SCOPE, "a", Some(3), f.top)
        .unwrap();
    t.add_net(craft_db::ROOT_SCOPE, "g9", f.top).unwrap();
    t.add_net(craft_db::ROOT_SCOPE, "sc_hfn1", f.top).unwrap();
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
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    );
    let done = done.unwrap();
    let _ = t.commit("buffer");
    let d = f.w.db.snapshot().design;
    let inst_names: Vec<_> = done
        .buffers
        .iter()
        .map(|(i, _)| d.inst_name(i).into_owned())
        .collect();
    assert_eq!(inst_names, ["g10", "g11"]);
    let net_names: Vec<_> = done
        .nets
        .iter()
        .map(|n| (d.net_name(n).into_owned(), d.nets.bit_of(*n)))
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
        port_moves: Vec::new(),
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
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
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
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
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
        craft_db::MasterRef::LibCell(cell(&f.w.libs, "INV2"))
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
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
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
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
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
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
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
    plan.net = Some(craft_core::id::NetId::new(5));
    second.net = Some(craft_core::id::NetId::new(3));
    let mut names = Names::scan(&snap.design, &[f.top]);
    let mut t = f.w.db.begin();
    let e = apply(
        &mut t,
        &f.w.libs,
        &mut names,
        &[plan, second],
        &[],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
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
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0026");
}

/// A plan or a resize that changes a `dont_touch` object is refused by `apply` (`OPT0091`) and
/// the transaction is left for the caller to drop.
#[test]
fn apply_refuses_a_marked_instance_and_a_marked_net() {
    use craft_db::dont_touch::DontTouch;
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
        craft_db::InstOrigin::Repair,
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
        craft_db::InstOrigin::Repair,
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
    use craft_db::dont_touch::DontTouch;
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
    craft_core::id::ModuleId,
    craft_core::id::NetId,
    [craft_core::id::InstId; 3],
) {
    use crate::common::{World, inst};
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let core = t
        .add_scope(
            craft_core::id::ScopeId::ROOT,
            top,
            "u_core",
            &craft_db::ScopeInfo::default(),
        )
        .unwrap();
    let input = t.add_net(craft_db::ROOT_SCOPE, "in", top).unwrap();
    let a = t.add_net(core, "a", top).unwrap();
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
    t.set_extension(std::sync::Arc::new(
        craft_db::HierRecord::default().with_rooted(true),
    ))
    .unwrap();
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
        port_moves: Vec::new(),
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
    let run = |db: &mut craft_db::Db, plan: BufferPlan| {
        let mut names = Names::scan(&db.snapshot().design, &[top]);
        let mut t = db.begin();
        let done = apply(
            &mut t,
            &libs,
            &mut names,
            &[plan],
            &[],
            craft_db::InstOrigin::Repair,
            &craft_db::dont_touch::DontTouch::none(),
        )
        .unwrap();
        let _ = t.commit("buffer");
        let d = db.snapshot().design;
        d.inst_name(done.buffers[0].0.raw()).into_owned()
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
    let mut made: std::collections::HashMap<&str, craft_core::id::ScopeId> =
        std::collections::HashMap::new();
    for path in scopes {
        let (up, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = made
            .get(up)
            .copied()
            .unwrap_or(craft_core::id::ScopeId::ROOT);
        let id = t
            .add_scope(parent, top, name, &craft_db::ScopeInfo::default())
            .unwrap();
        made.insert(path, id);
    }
    let input = t.add_net(craft_db::ROOT_SCOPE, "in", top).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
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
    t.set_extension(std::sync::Arc::new(
        craft_db::HierRecord::default().with_rooted(true),
    ))
    .unwrap();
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
        port_moves: Vec::new(),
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
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    let _ = t.commit("buffer");
    let d = w.db.snapshot().design;
    d.inst_name(done.buffers[0].0.raw()).into_owned()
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

/// A top with one instance `u0` of the module `blk`, which `design.block` marks when `block`.
fn block_instance_world(
    block: bool,
) -> (
    crate::common::World,
    craft_core::id::ModuleId,
    InstId,
    craft_core::id::NetId,
) {
    let mut w = crate::common::World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let blk = t.add_module("blk");
    t.set_top(Some(top)).unwrap();
    let n = t.add_net(craft_db::ROOT_SCOPE, "n", top).unwrap();
    let u = crate::common::sub(&mut t, top, "u0", blk, &[]);
    let _ = t.commit("design");
    if block {
        let mut t = w.db.begin();
        craft_db::set_block(&mut t, "blk").unwrap();
        let _ = t.commit("block");
    }
    (w, top, u, n)
}

/// The top repair never resizes or clones an instance of a block: `apply` refuses the plan with
/// its own code, and the fault hook shows the guard is what refuses it. An instance of a module
/// that is no block keeps the generic refusal.
#[test]
fn a_resize_of_a_block_instance_is_refused_by_its_own_code() {
    let resize = |w: &crate::common::World, u: InstId| ResizePlan {
        inst: u,
        from: cell(&w.libs, "INV1"),
        to: cell(&w.libs, "INV2"),
    };
    let run = |w: &mut crate::common::World, top, plan: &ResizePlan| {
        let snap = w.db.snapshot();
        let mut names = Names::scan(&snap.design, &[top]);
        let mut t = w.db.begin();
        apply(
            &mut t,
            &w.libs,
            &mut names,
            &[],
            std::slice::from_ref(plan),
            craft_db::InstOrigin::Repair,
            &craft_db::dont_touch::DontTouch::none(),
        )
        .unwrap_err()
    };
    let (mut w, top, u, _) = block_instance_world(true);
    let plan = resize(&w, u);
    let e = run(&mut w, top, &plan);
    assert_eq!(e.code().as_str(), "OPT0238", "{}", e.message);
    assert!(
        e.message.contains("u0") && e.message.contains("resizes"),
        "{}",
        e.message
    );
    // With the guard off the plan meets the generic check instead.
    {
        let _armed = sc_opt::hooks::arm(sc_opt::hooks::EditFault::BlockResize);
        let e = run(&mut w, top, &plan);
        assert_eq!(e.code().as_str(), "OPT0025", "{}", e.message);
    }
    // A module that is no block is no cell either, and the generic check names it.
    let (mut w, top, u, _) = block_instance_world(false);
    let plan = resize(&w, u);
    let e = run(&mut w, top, &plan);
    assert_eq!(e.code().as_str(), "OPT0025", "{}", e.message);
}

/// The clone of a block instance is refused by the guard alone: the plan of the clone has no
/// other check that stops it, so with the guard off the clone is made.
#[test]
fn a_clone_of_a_block_instance_is_refused_by_its_own_code() {
    use sc_opt::engine::family::CloneEdit;
    use sc_opt::engine::{ApplyCx, Edit, apply as apply_edits};
    let (mut w, top, u, net) = block_instance_world(true);
    let run = |w: &mut crate::common::World| {
        let snap = w.db.snapshot();
        let marks = craft_db::dont_touch::DontTouch::none();
        let hier = Hier::new(&snap.design, &w.libs).unwrap();
        let remove_guard = sc_opt::remove::Guard::default();
        let mut cx = ApplyCx {
            libs: &w.libs,
            names: Names::scan(&snap.design, &[top]),
            guard: sc_opt::Guard::new(&snap.design, &marks),
            marks: &marks,
            hier: &hier,
            origin: craft_db::InstOrigin::Repair,
            place: false,
            check: false,
            remove_guard: &remove_guard,
        };
        let edit = Edit::Clone(CloneEdit {
            inst: u,
            module: top,
            net,
            cell: cell(&w.libs, "INV2"),
            at: origin(),
            moved: Vec::new(),
            load_insts: Vec::new(),
        });
        let mut t = w.db.begin();
        apply_edits(&mut t, &mut cx, &[edit])
    };
    let e = run(&mut w).unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0238", "{}", e.message);
    assert!(
        e.message.contains("u0") && e.message.contains("clones"),
        "{}",
        e.message
    );
    let _armed = sc_opt::hooks::arm(sc_opt::hooks::EditFault::BlockResize);
    let r = run(&mut w);
    assert!(
        r.as_ref()
            .err()
            .is_none_or(|e| e.code().as_str() != "OPT0238"),
        "{:?}",
        r.err().map(|e| e.message)
    );
}

/// The database drops the stored network of a net when a pin joins or leaves it: the buffer
/// edit of a design with extracted parasitics holds those drops and passes its check.
#[test]
fn a_buffer_on_a_net_with_stored_parasitics_passes_the_check() {
    use craft_db::parasitics::{RcNet, RcNode};
    let mut f = flat();
    let snap = f.w.db.snapshot();
    let corner = snap.design.corners[0].rc.clone();
    let pins = [
        pin_of(&snap.design, f.drv, "Y"),
        pin_of(&snap.design, f.sinks[0], "A"),
    ];
    let node = |p, x| RcNode {
        pin: Some(p),
        at: craft_core::geom::Point { x, y: 0 },
        layer: None,
    };
    let rc = RcNet {
        nodes: vec![node(pins[0], 0), node(pins[1], 10)],
        res: vec![(0, 1, 1.0)],
        gnd: vec![0.5, 0.5],
        couple: Vec::new(),
    };
    let mut t = f.w.db.begin();
    t.set_parasitics(&corner, vec![(f.a, rc)]).unwrap();
    let _ = t.commit("extract");
    let (plan, snap) = plain(&f, &[0, 1]);
    let hier = Hier::new(&snap.design, &f.w.libs).unwrap();
    let mut names = Names::scan(&snap.design, &[f.top]);
    let mut t = f.w.db.begin();
    apply(
        &mut t,
        &f.w.libs,
        &mut names,
        &[plan],
        &[],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    assert!(
        t.ops()
            .unwrap()
            .iter()
            .any(|o| matches!(o, Op::DropParasitics { net } if *net == f.a)),
        "the edit drops the network of the net"
    );
    assert_eq!(verify(&hier, &t).unwrap().buffers, 1);
}
