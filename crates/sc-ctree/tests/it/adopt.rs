//! Adoption: roles, order, lookups, gates as roots of trees below, errors.

use std::sync::Arc;

use sc_core::geom::Point;
use sc_ctree::{ClockSource, Obj, Role, UserData};

use crate::common::pin_of;
use crate::sample::{adopted, build, sources};

#[test]
fn adopt_gives_every_role_in_breadth_first_order() {
    let (s, rec) = adopted();
    let db = &s.db;
    assert!(rec.is_live());
    assert_eq!(rec.trees().len(), 2);
    // Pins sort before ports, so the tree of the gate output comes first.
    let gt = &rec.trees()[0];
    let top = &rec.trees()[1];
    assert_eq!(top.root(), Obj::Port(s.clk_port));
    assert_eq!(gt.root(), Obj::Pin(pin_of(db, s.g0, "GCLK")));
    assert_eq!(top.meta().clocks, ["clk"]);
    assert_eq!(gt.meta().clocks, ["clk"]);
    assert_eq!(gt.meta().builder, "adopted");
    assert_eq!(gt.meta().parent_gate, Some(pin_of(db, s.g0, "CLK").raw()));
    assert_eq!(top.meta().parent_gate, None);

    let row = |t: &sc_ctree::Tree, i: u32| (t.role(i), t.obj(i), t.parent(i), t.net(i));
    let [r0, r1, r2, r3] = s.r;
    // Root, then its children by pin ID (b0/A before r3/CLK), then the children of b0 by
    // pin ID and the port last, then those of i0.
    assert_eq!(top.len(), 9);
    assert_eq!(
        row(top, 0),
        (Role::Root, Obj::Port(s.clk_port), None, Some(s.clk))
    );
    assert_eq!(
        row(top, 1),
        (
            Role::Buffer,
            Obj::Pin(pin_of(db, s.b0, "A")),
            Some(0),
            Some(s.n0)
        )
    );
    assert_eq!(
        row(top, 2),
        (Role::Sink, Obj::Pin(pin_of(db, r3, "CLK")), Some(0), None)
    );
    assert_eq!(
        row(top, 3),
        (
            Role::Inverter,
            Obj::Pin(pin_of(db, s.i0, "A")),
            Some(1),
            Some(s.n1)
        )
    );
    assert_eq!(
        row(top, 4),
        (Role::Gate, Obj::Pin(pin_of(db, s.g0, "CLK")), Some(1), None)
    );
    assert_eq!(
        row(top, 5),
        (Role::Sink, Obj::Pin(pin_of(db, r3, "D")), Some(1), None)
    );
    assert_eq!(
        row(top, 6),
        (Role::Sink, Obj::Port(s.clk_out), Some(1), None)
    );
    assert_eq!(
        row(top, 7),
        (Role::Sink, Obj::Pin(pin_of(db, r0, "CLK")), Some(3), None)
    );
    assert_eq!(
        row(top, 8),
        (Role::Sink, Obj::Pin(pin_of(db, r1, "CLK")), Some(3), None)
    );
    assert_eq!(top.children(0), 1..3);
    assert_eq!(top.children(1), 3..7);
    assert_eq!(top.children(3), 7..9);
    assert_eq!(top.children(8), 9..9);
    assert_eq!(top.levels(), [0, 1, 0, 2, 2, 1, 1, 2, 2]);
    assert!(top.owned(1) && top.owned(3) && !top.owned(4) && !top.owned(0));
    // Places: pin shape centres of the cells at their origins (pins 2 DBU wide at x 0, 3, 6).
    assert_eq!(top.at(1), Point { x: 101, y: 1 });
    assert_eq!(top.at(7), Point { x: 301, y: 1 });
    // Planned wire: rectilinear distance to the parent.
    assert_eq!(top.wire(7), 301 - 201);
    assert_eq!(gt.len(), 2);
    assert_eq!(
        row(gt, 1),
        (Role::Sink, Obj::Pin(pin_of(db, r2, "CLK")), Some(0), None)
    );

    // Lookups by pin, port and net.
    let f = rec.find(Obj::Pin(pin_of(db, r1, "CLK"))).unwrap();
    assert_eq!((f.tree, f.node), (1, 8));
    assert_eq!(rec.find(Obj::Port(s.clk_out)).unwrap().node, 6);
    assert_eq!(rec.driver_of(s.n1).unwrap().node, 3);
    assert_eq!(rec.driver_of(s.gclk).unwrap().tree, 0);
    assert_eq!(rec.driver_of(s.d), None);
    assert_eq!(rec.find(Obj::Pin(pin_of(db, r1, "D"))), None);
    let d = db.snapshot().design;
    assert_eq!(rec.nodes_of_inst(&d, s.b0).len(), 1);
}

#[test]
fn adopt_is_the_same_at_any_thread_count() {
    let s = build();
    let d = s.db.snapshot().design;
    let src = sources(&s);
    sc_kernel::determinism_check(|| {
        sc_ctree::adopt(&d, &src, Arc::new(UserData::default()))
            .unwrap()
            .record
    });
}

#[test]
fn adopt_refuses_designs_it_cannot_read() {
    let s = build();
    let d = s.db.snapshot().design;
    let user = || Arc::new(UserData::default());
    let err = sc_ctree::adopt(&d, &[], user()).unwrap_err();
    assert_eq!(err.code().as_str(), "CTR0004");
    let virt = [ClockSource {
        clock: "v".into(),
        obj: None,
    }];
    let err = sc_ctree::adopt(&d, &virt, user()).unwrap_err();
    assert_eq!(err.code().as_str(), "CTR0004");
    // A clock on an input pin drives nothing.
    let on_input = [ClockSource {
        clock: "c".into(),
        obj: Some(Obj::Pin(pin_of(&s.db, s.b0, "A"))),
    }];
    let err = sc_ctree::adopt(&d, &on_input, user()).unwrap_err();
    assert_eq!(err.code().as_str(), "CTR0002");
    assert!(err.message.contains("b0/A"), "{}", err.message);
    // A virtual clock beside a real one is a note.
    let mut both = sources(&s);
    both.extend(virt);
    let a = sc_ctree::adopt(&d, &both, user()).unwrap();
    assert_eq!(a.notes.len(), 1);
    assert_eq!(a.notes[0].code().as_str(), "CTR0005");
    assert!(a.notes[0].message.contains("`v`"));
}

#[test]
fn a_clock_on_a_buffer_output_ends_the_tree_above_at_that_buffer() {
    let s = build();
    let d = s.db.snapshot().design;
    let mut src = sources(&s);
    src.push(ClockSource {
        clock: "div".into(),
        obj: Some(Obj::Pin(pin_of(&s.db, s.i0, "X"))),
    });
    let rec = sc_ctree::adopt(&d, &src, Arc::new(UserData::default()))
        .unwrap()
        .record;
    assert_eq!(rec.trees().len(), 3);
    let i0a = rec.find(Obj::Pin(pin_of(&s.db, s.i0, "A"))).unwrap();
    let t = &rec.trees()[i0a.tree as usize];
    assert_eq!(t.role(i0a.node), Role::Gate);
    let div = rec.find(Obj::Pin(pin_of(&s.db, s.i0, "X"))).unwrap();
    let dt = &rec.trees()[div.tree as usize];
    assert_eq!(dt.meta().clocks, ["div"]);
    assert_eq!(dt.meta().parent_gate, Some(i0a_pin(&s)));
    assert_eq!(dt.len(), 3);
}

fn i0a_pin(s: &crate::sample::Sample) -> u32 {
    pin_of(&s.db, s.i0, "A").raw()
}

#[test]
fn a_loop_of_buffers_is_an_error() {
    let mut s = build();
    let top = s.db.snapshot().design.top.unwrap();
    let mut t = s.db.begin();
    // A buffer from n1 back to n0.
    crate::common::cell(
        &mut t,
        top,
        "loop",
        "BUF",
        &[("A", Some(s.n1)), ("X", Some(s.n0))],
        (0, 0),
    );
    let _ = t.commit("loop");
    let d = s.db.snapshot().design;
    let err = sc_ctree::adopt(&d, &sources(&s), Arc::new(UserData::default())).unwrap_err();
    assert_eq!(err.code().as_str(), "CTR0003");
    assert!(err.message.contains("`n0`"), "{}", err.message);
}

#[test]
fn a_design_with_a_module_instance_is_not_flat() {
    let mut s = build();
    let mut t = s.db.begin();
    let sub = t.add_module("sub");
    let top = t.design().top.unwrap();
    t.add_inst("u", top, sc_db::MasterRef::Module(sub)).unwrap();
    let _ = t.commit("sub");
    let d = s.db.snapshot().design;
    let err = sc_ctree::adopt(&d, &sources(&s), Arc::new(UserData::default())).unwrap_err();
    assert_eq!(err.code().as_str(), "CTR0001");
    assert!(err.message.contains("`u`"));
}

#[test]
fn repeaters_are_told_by_function_pins_and_arc() {
    use sc_db::library::Repeater;
    let lib = crate::common::libset();
    let rep = |n: &str| lib.master(lib.cell(n).unwrap()).repeater().map(|r| r.kind);
    assert_eq!(rep("BUF"), Some(Repeater::Buffer));
    assert_eq!(rep("INV"), Some(Repeater::Inverter));
    for n in ["AND2", "DFF", "ICG"] {
        assert_eq!(rep(n), None, "{n}");
    }
    // No arc of the matching sense, or a three-state output: not a repeater.
    let mut m = lib.master(lib.cell("BUF").unwrap()).clone();
    m.arcs[0].sense = sc_db::library::Sense::Negative;
    assert_eq!(m.repeater(), None);
    let mut m = lib.master(lib.cell("BUF").unwrap()).clone();
    m.pins[1].three_state = m.pins[1].function.clone();
    assert_eq!(m.repeater(), None);
    let r = lib.master(lib.cell("INV").unwrap()).repeater().unwrap();
    assert_eq!((r.input, r.output), (0, 1));
}

#[test]
fn two_clock_ports_on_one_net_meet() {
    let mut s = build();
    let mut t = s.db.begin();
    let top = t.design().top.unwrap();
    let p2 = t
        .add_port(top, "clk2", None, sc_db::PortDir::Input)
        .unwrap();
    t.connect_port(p2, Some(s.clk)).unwrap();
    let _ = t.commit("clk2");
    let mut src = sources(&s);
    src.push(ClockSource {
        clock: "clk2".into(),
        obj: Some(Obj::Port(p2)),
    });
    let d = s.db.snapshot().design;
    let err = sc_ctree::adopt(&d, &src, Arc::new(UserData::default())).unwrap_err();
    assert_eq!(err.code().as_str(), "CTR0008");
    assert!(err.message.contains("two nodes"), "{}", err.message);
}
