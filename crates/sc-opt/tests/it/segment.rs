//! Module segments of a flat net on hand-built hierarchies.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    clippy::similar_names,
    reason = "test code"
)]

use sc_db::PortDir;
use sc_opt::{Entry, Hier, Link, SegError};

use crate::common::{World, inst, pin_of, port, sub};

/// Driver in the top, sinks in the top and in two children.
#[test]
fn driver_in_the_top_with_sinks_in_two_children() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    let m2 = t.add_module("m2");
    t.set_top(Some(top)).unwrap();
    let a = t.add_net(sc_db::ROOT_SCOPE, "a", top).unwrap();
    let n1 = t.add_net(sc_db::ROOT_SCOPE, "n1", m1).unwrap();
    let n2 = t.add_net(sc_db::ROOT_SCOPE, "n2", m2).unwrap();
    port(&mut t, m1, "p", PortDir::Input, n1);
    port(&mut t, m2, "p", PortDir::Input, n2);
    let d = inst(&w.libs, &mut t, top, "d", "INV1", &[("Y", a)]);
    let s0 = inst(&w.libs, &mut t, top, "s0", "INV1", &[("A", a)]);
    let s1 = inst(&w.libs, &mut t, m1, "s1", "INV1", &[("A", n1)]);
    let s1b = inst(&w.libs, &mut t, m1, "s1b", "INV1", &[("A", n1)]);
    let s2 = inst(&w.libs, &mut t, m2, "s2", "INV1", &[("A", n2)]);
    let c1 = sub(&mut t, top, "c1", m1, &[("p", a)]);
    let c2 = sub(&mut t, top, "c2", m2, &[("p", a)]);
    let _ = t.commit("design");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(a).unwrap();
    let d_ = &snap.design;
    assert_eq!(segs.segs.len(), 3);
    assert_eq!(segs.driver(), Entry::Driver(pin_of(d_, d, "Y")));
    assert_eq!(segs.post, [1, 2, 0]);
    assert_eq!(segs.depth(), 1);
    let root = &segs.segs[0];
    assert_eq!((root.module, root.net, root.parent), (top, a, None));
    assert_eq!(root.sinks, [pin_of(d_, s0, "A")]);
    let pins: Vec<_> = root.pins.iter().map(|e| (e.pin, e.link)).collect();
    assert_eq!(
        pins,
        [
            (pin_of(d_, c1, "p"), Link::Child(1)),
            (pin_of(d_, c2, "p"), Link::Child(2))
        ]
    );
    assert!(root.ports.is_empty());
    let one = &segs.segs[1];
    let p1 = d_.module_ports(m1)[0];
    assert_eq!(one.entry, Entry::Port(sc_core::id::PortId::new(p1)));
    assert_eq!(one.parent, Some(0));
    assert_eq!(one.depth, 1);
    assert_eq!(one.sinks, [pin_of(d_, s1, "A"), pin_of(d_, s1b, "A")]);
    assert!(
        one.ports.is_empty(),
        "the entry port is not a fixed boundary"
    );
    assert_eq!(segs.segs[2].sinks, [pin_of(d_, s2, "A")]);
    assert_eq!(segs.sink_count(d_), 4);
    assert_eq!(segs.max_fixed_ports(), 0);
    // The same flat net from a net inside a child.
    assert_eq!(hier.segments(n2).unwrap(), segs);
}

/// Driver in a child, most sinks in the parent (the upward case).
#[test]
fn driver_in_a_child_with_sinks_in_the_parent() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    let m2 = t.add_module("m2");
    t.set_top(Some(top)).unwrap();
    let a = t.add_net(sc_db::ROOT_SCOPE, "a", top).unwrap();
    let n1 = t.add_net(sc_db::ROOT_SCOPE, "n1", m1).unwrap();
    let n2 = t.add_net(sc_db::ROOT_SCOPE, "n2", m2).unwrap();
    let q = port(&mut t, m1, "q", PortDir::Output, n1);
    port(&mut t, m2, "p", PortDir::Input, n2);
    let y = inst(&w.libs, &mut t, m1, "y", "INV1", &[("Y", n1)]);
    let local = inst(&w.libs, &mut t, m1, "local", "INV1", &[("A", n1)]);
    let mut sinks = Vec::new();
    for i in 0..3 {
        sinks.push(inst(
            &w.libs,
            &mut t,
            top,
            &format!("s{i}"),
            "INV1",
            &[("A", a)],
        ));
    }
    let c1 = sub(&mut t, top, "c1", m1, &[("q", a)]);
    let c2 = sub(&mut t, top, "c2", m2, &[("p", a)]);
    let s2 = inst(&w.libs, &mut t, m2, "s2", "INV1", &[("A", n2)]);
    let _ = t.commit("design");
    let snap = w.db.snapshot();
    let d_ = &snap.design;
    let hier = Hier::new(d_, &w.libs).unwrap();
    let segs = hier.segments(a).unwrap();
    assert_eq!(segs.segs.len(), 3);
    // The driver's segment is the root, whatever net the walk started from.
    let root = &segs.segs[0];
    assert_eq!((root.module, root.net), (m1, n1));
    assert_eq!(root.entry, Entry::Driver(pin_of(d_, y, "Y")));
    assert_eq!(root.sinks, [pin_of(d_, local, "A")]);
    assert_eq!(root.ports.len(), 1);
    assert_eq!(root.ports[0].port, q);
    assert_eq!(root.ports[0].link, Link::Child(1));
    assert_eq!(segs.max_fixed_ports(), 1);
    let up = &segs.segs[1];
    assert_eq!((up.module, up.net, up.parent), (top, a, Some(0)));
    assert_eq!(up.entry, Entry::Pin(pin_of(d_, c1, "q")));
    assert_eq!(up.sinks.len(), 3);
    assert_eq!(up.sinks[0], pin_of(d_, sinks[0], "A"));
    assert_eq!(up.pins.len(), 1, "the entry pin is not listed again");
    assert_eq!(up.pins[0].pin, pin_of(d_, c2, "p"));
    assert_eq!(up.pins[0].link, Link::Child(2));
    assert_eq!(segs.segs[2].sinks, [pin_of(d_, s2, "A")]);
    assert_eq!(segs.post, [2, 1, 0]);
    assert_eq!(segs.depth(), 2);
    assert_eq!(hier.segments(n1).unwrap(), segs);
    assert_eq!(hier.segments(n2).unwrap(), segs);
}

/// Driver in a grandchild.
#[test]
fn driver_in_a_grandchild() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let mid = t.add_module("mid");
    let leaf = t.add_module("leaf");
    t.set_top(Some(top)).unwrap();
    let a = t.add_net(sc_db::ROOT_SCOPE, "a", top).unwrap();
    let b = t.add_net(sc_db::ROOT_SCOPE, "b", mid).unwrap();
    let c = t.add_net(sc_db::ROOT_SCOPE, "c", leaf).unwrap();
    port(&mut t, mid, "q", PortDir::Output, b);
    port(&mut t, leaf, "q", PortDir::Output, c);
    let y = inst(&w.libs, &mut t, leaf, "y", "INV1", &[("Y", c)]);
    let sm = inst(&w.libs, &mut t, mid, "sm", "INV1", &[("A", b)]);
    let st = inst(&w.libs, &mut t, top, "st", "INV1", &[("A", a)]);
    let cm = sub(&mut t, top, "cm", mid, &[("q", a)]);
    let cl = sub(&mut t, mid, "cl", leaf, &[("q", b)]);
    let _ = t.commit("design");
    let snap = w.db.snapshot();
    let d_ = &snap.design;
    let hier = Hier::new(d_, &w.libs).unwrap();
    let segs = hier.segments(a).unwrap();
    let modules: Vec<_> = segs.segs.iter().map(|s| s.module).collect();
    assert_eq!(modules, [leaf, mid, top]);
    assert_eq!(segs.segs[0].entry, Entry::Driver(pin_of(d_, y, "Y")));
    assert_eq!(segs.segs[1].entry, Entry::Pin(pin_of(d_, cl, "q")));
    assert_eq!(segs.segs[2].entry, Entry::Pin(pin_of(d_, cm, "q")));
    assert_eq!(segs.segs[1].sinks, [pin_of(d_, sm, "A")]);
    assert_eq!(segs.segs[2].sinks, [pin_of(d_, st, "A")]);
    assert_eq!(segs.post, [2, 1, 0]);
    assert_eq!(segs.depth(), 2);
}

/// A net bound to two output ports: both are fixed boundaries of the root segment.
#[test]
fn a_net_bound_to_two_output_ports() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let a = t.add_net(sc_db::ROOT_SCOPE, "a", top).unwrap();
    let b = t.add_net(sc_db::ROOT_SCOPE, "b", top).unwrap();
    let n1 = t.add_net(sc_db::ROOT_SCOPE, "n1", m1).unwrap();
    let q1 = port(&mut t, m1, "q1", PortDir::Output, n1);
    let q2 = port(&mut t, m1, "q2", PortDir::Output, n1);
    inst(&w.libs, &mut t, m1, "y", "INV1", &[("Y", n1)]);
    inst(&w.libs, &mut t, top, "sa", "INV1", &[("A", a)]);
    inst(&w.libs, &mut t, top, "sb", "INV1", &[("A", b)]);
    sub(&mut t, top, "c1", m1, &[("q1", a), ("q2", b)]);
    let _ = t.commit("design");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(n1).unwrap();
    assert_eq!(segs.segs.len(), 3);
    let ports: Vec<_> = segs.segs[0]
        .ports
        .iter()
        .map(|e| (e.port, e.link))
        .collect();
    assert_eq!(ports, [(q1, Link::Child(1)), (q2, Link::Child(2))]);
    assert_eq!(segs.max_fixed_ports(), 2);
    assert_eq!(segs.segs[1].net, a);
    assert_eq!(segs.segs[2].net, b);
    assert_eq!(segs.post, [1, 2, 0]);
}

/// An input port of the top module drives the net.
#[test]
fn a_top_input_port_is_the_driver() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let a = t.add_net(sc_db::ROOT_SCOPE, "a", top).unwrap();
    let pi = port(&mut t, top, "in", PortDir::Input, a);
    let po = port(&mut t, top, "out", PortDir::Output, a);
    let s = inst(&w.libs, &mut t, top, "s", "INV1", &[("A", a)]);
    let _ = t.commit("design");
    let snap = w.db.snapshot();
    let d_ = &snap.design;
    let hier = Hier::new(d_, &w.libs).unwrap();
    let segs = hier.segments(a).unwrap();
    assert_eq!(segs.segs.len(), 1);
    assert_eq!(segs.driver(), Entry::TopPort(pi));
    let root = &segs.segs[0];
    assert_eq!(root.sinks, [pin_of(d_, s, "A")]);
    assert_eq!(root.ports.len(), 1, "the driving port is the entry");
    assert_eq!((root.ports[0].port, root.ports[0].link), (po, Link::Open));
    assert_eq!(segs.sink_count(d_), 2, "a leaf sink and the output port");
    assert_eq!(segs.post, [0]);
}

/// Two boundaries that reach the same net close a cycle and stay where they are.
#[test]
fn a_boundary_to_a_net_already_reached_is_a_cycle() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let a = t.add_net(sc_db::ROOT_SCOPE, "a", top).unwrap();
    let n1 = t.add_net(sc_db::ROOT_SCOPE, "n1", m1).unwrap();
    let p = port(&mut t, m1, "p", PortDir::Input, n1);
    let q = port(&mut t, m1, "q", PortDir::Input, n1);
    inst(&w.libs, &mut t, top, "d", "INV1", &[("Y", a)]);
    inst(&w.libs, &mut t, m1, "s", "INV1", &[("A", n1)]);
    let c1 = sub(&mut t, top, "c1", m1, &[("p", a), ("q", a)]);
    let _ = t.commit("design");
    let snap = w.db.snapshot();
    let d_ = &snap.design;
    let hier = Hier::new(d_, &w.libs).unwrap();
    let segs = hier.segments(a).unwrap();
    assert_eq!(segs.segs.len(), 2);
    let links: Vec<_> = segs.segs[0].pins.iter().map(|e| (e.pin, e.link)).collect();
    assert_eq!(
        links,
        [
            (pin_of(d_, c1, "p"), Link::Child(1)),
            (pin_of(d_, c1, "q"), Link::Cycle)
        ]
    );
    assert!(segs.segs[0].pins[0].movable());
    assert!(!segs.segs[0].pins[1].movable());
    assert_eq!(segs.segs[0].fixed_pins(), 1);
    assert_eq!(segs.segs[1].entry, Entry::Port(p));
    assert_eq!(segs.segs[1].ports.len(), 1);
    assert_eq!(segs.segs[1].ports[0].port, q);
    assert_eq!(segs.segs[1].ports[0].link, Link::Cycle);
}

#[test]
fn nets_without_one_driver_are_refused() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let none = t.add_net(sc_db::ROOT_SCOPE, "none", top).unwrap();
    let two = t.add_net(sc_db::ROOT_SCOPE, "two", top).unwrap();
    let tri = t.add_net(sc_db::ROOT_SCOPE, "tri", top).unwrap();
    inst(&w.libs, &mut t, top, "s", "INV1", &[("A", none)]);
    let d1 = inst(&w.libs, &mut t, top, "d1", "INV1", &[("Y", two)]);
    let d2 = inst(&w.libs, &mut t, top, "d2", "INV1", &[("Y", two)]);
    let io = inst(&w.libs, &mut t, top, "io", "TRI", &[("IO", tri)]);
    let _ = t.commit("design");
    let snap = w.db.snapshot();
    let d_ = &snap.design;
    let hier = Hier::new(d_, &w.libs).unwrap();
    assert_eq!(hier.segments(none), Err(SegError::NoDriver(none)));
    assert_eq!(
        hier.segments(two),
        Err(SegError::MultiDriver(vec![
            Entry::Driver(pin_of(d_, d1, "Y")),
            Entry::Driver(pin_of(d_, d2, "Y"))
        ]))
    );
    assert_eq!(
        hier.segments(tri),
        Err(SegError::Inout(Entry::Driver(pin_of(d_, io, "IO"))))
    );
}

/// The one predicate of the repairs that move pins: a net stays whole when a leaf pin of no known
/// direction or a bidirectional port is on it, the cases the check of an edit refuses.
#[test]
fn a_net_with_a_bidirectional_terminal_is_kept_whole() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let clean = t.add_net(sc_db::ROOT_SCOPE, "clean", top).unwrap();
    let tri = t.add_net(sc_db::ROOT_SCOPE, "tri", top).unwrap();
    let wide = t.add_net(sc_db::ROOT_SCOPE, "wide", top).unwrap();
    inst(&w.libs, &mut t, top, "d0", "INV1", &[("Y", clean)]);
    inst(&w.libs, &mut t, top, "s0", "INV1", &[("A", clean)]);
    inst(&w.libs, &mut t, top, "io", "TRI", &[("IO", tri)]);
    inst(&w.libs, &mut t, top, "d1", "INV1", &[("Y", wide)]);
    inst(&w.libs, &mut t, top, "s1", "INV1", &[("A", wide)]);
    port(&mut t, top, "p", PortDir::Inout, wide);
    let _ = t.commit("design");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    assert!(!hier.keeps_whole(clean));
    assert!(hier.keeps_whole(tri), "a bidirectional leaf pin");
    assert!(hier.keeps_whole(wide), "a bidirectional port");
}

/// A module with two instances is `DB0225`, naming the module and its second instance.
#[test]
fn a_shared_module_is_db0225() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let a = t.add_net(sc_db::ROOT_SCOPE, "a", top).unwrap();
    let n1 = t.add_net(sc_db::ROOT_SCOPE, "n1", m1).unwrap();
    port(&mut t, m1, "p", PortDir::Input, n1);
    sub(&mut t, top, "u1", m1, &[("p", a)]);
    sub(&mut t, top, "u2", m1, &[("p", a)]);
    let _ = t.commit("design");
    let snap = w.db.snapshot();
    let e = Hier::new(&snap.design, &w.libs).unwrap_err();
    assert_eq!(e.code().as_str(), "DB0225");
    assert_eq!(e.severity(), sc_api::diag::Severity::Error);
    assert_eq!(
        e.message,
        "module `m1` is instantiated more than once (1 more, such as `top/u2`); run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first"
    );
}
