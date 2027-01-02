//! The module filter of the clone on a hand-built two-module design.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_db::PortDir;
use sc_opt::engine::clone::loads_in_module;

use crate::common::{World, inst, pin_of, port, sub};

/// A driver and a load in the top module on net `a`, a child module `m1` with a load on its own
/// net behind a port, and a load of the child that is wrongly joined to `a` itself (the
/// database does not check the module of a net). The clone moves a load only when it is a pin of
/// the module of the net on that net. Mutation: leave the module test out of `loads_in_module`
/// and the load of the child that is on `a` is accepted.
#[test]
fn a_load_of_another_module_is_never_moved_to_the_copy() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let n1 = t.add_net(craft_db::ROOT_SCOPE, "n1", m1).unwrap();
    port(&mut t, m1, "p", PortDir::Input, n1);
    let d = inst(&w.libs, &mut t, top, "d", "INV1", &[("Y", a)]);
    let s0 = inst(&w.libs, &mut t, top, "s0", "INV1", &[("A", a)]);
    let inside = inst(&w.libs, &mut t, m1, "s1", "INV1", &[("A", n1)]);
    let joined = inst(&w.libs, &mut t, m1, "s2", "INV1", &[("A", a)]);
    sub(&mut t, top, "c1", m1, &[("p", a)]);
    let _ = t.commit("design");
    let snap = w.db.snapshot();
    let des = &snap.design;
    let (p0, p1, p2) = (
        pin_of(des, s0, "A"),
        pin_of(des, inside, "A"),
        pin_of(des, joined, "A"),
    );
    let _ = d;
    // A load of the top module on the net: moved.
    assert!(loads_in_module(des, a, top, &[p0]));
    // A load inside the child, on the net of the child: stays.
    assert!(!loads_in_module(des, a, top, &[p1]));
    // A load of the child that is on the net of the top: stays (the module test).
    assert!(!loads_in_module(des, a, top, &[p2]));
    // One such load among others refuses the whole set.
    assert!(!loads_in_module(des, a, top, &[p0, p2]));
}
