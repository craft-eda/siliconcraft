//! Adoption: roles, order, lookups, gates as roots of trees below, errors.

use std::sync::Arc;

use craft_core::geom::Point;
use sc_ctree::{ClockSource, Obj, Role, UserData};

use crate::common::{World, cell, pin_of};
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
    craft_kernel::determinism_check(|| {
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
    t.add_inst(
        craft_db::ROOT_SCOPE,
        "u",
        top,
        craft_db::MasterRef::Module(sub),
    )
    .unwrap();
    let _ = t.commit("sub");
    let d = s.db.snapshot().design;
    let err = sc_ctree::adopt(&d, &sources(&s), Arc::new(UserData::default())).unwrap_err();
    assert_eq!(err.code().as_str(), "CTR0001");
    assert!(err.message.contains("`u`"));
}

#[test]
fn repeaters_are_told_by_function_pins_and_arc() {
    use craft_db::library::Repeater;
    let lib = crate::common::libset();
    let rep = |n: &str| lib.master(lib.cell(n).unwrap()).repeater().map(|r| r.kind);
    assert_eq!(rep("BUF"), Some(Repeater::Buffer));
    assert_eq!(rep("INV"), Some(Repeater::Inverter));
    for n in ["AND2", "DFF", "ICG"] {
        assert_eq!(rep(n), None, "{n}");
    }
    // No arc of the matching sense, or a three-state output: not a repeater.
    let mut m = lib.master(lib.cell("BUF").unwrap()).clone();
    m.arcs[0].sense = craft_db::library::Sense::Negative;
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
        .add_port(top, "clk2", None, craft_db::PortDir::Input)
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

/// A clock port with chains of inverters; each `(name, input net index, output net index)`
/// and registers `(name, clock net index)`. Net 0 is the clock net.
fn chains(
    invs: &[(&str, usize, usize)],
    regs: &[(&str, usize)],
) -> (World, Vec<craft_core::id::InstId>) {
    let mut w = World::new();
    let top = w.top;
    let n = invs.iter().map(|i| i.2).max().unwrap_or(0);
    let mut t = w.db.begin();
    let mut nets = vec![w.clk];
    for k in 1..=n {
        nets.push(
            t.add_net(craft_db::ROOT_SCOPE, &format!("n{k}"), top)
                .unwrap(),
        );
    }
    let mut out = Vec::new();
    for (name, a, x) in invs {
        out.push(cell(
            &mut t,
            top,
            name,
            "INV",
            &[("A", Some(nets[*a])), ("X", Some(nets[*x]))],
            (10, 10),
        ));
    }
    for (name, c) in regs {
        cell(
            &mut t,
            top,
            name,
            "DFF",
            &[("CLK", Some(nets[*c])), ("D", None), ("Q", None)],
            (20, 20),
        );
    }
    let _ = t.commit("chains");
    (w, out)
}

fn kept_names(w: &World) -> Vec<String> {
    let d = w.db.snapshot().design;
    let src = vec![ClockSource {
        clock: "clk".into(),
        obj: Some(Obj::Port(w.clk_port)),
    }];
    let a = sc_ctree::adopt(&d, &src, Arc::new(UserData::default())).unwrap();
    sc_ctree::kept_inverters(&d, &a.record)
        .unwrap()
        .into_iter()
        .map(|p| sc_ctree::netlist::obj_name(&d, Obj::Pin(p)))
        .collect()
}

// The cases below are worked by hand: an inverter stays when it is the topmost with a leaf at
// an odd count from the driver that stays.

#[test]
fn a_pair_of_inverters_goes() {
    let (w, _) = chains(&[("i0", 0, 1), ("i1", 1, 2)], &[("r", 2)]);
    assert_eq!(kept_names(&w), Vec::<String>::new());
}

#[test]
fn one_inverter_stays() {
    let (w, _) = chains(&[("i0", 0, 1)], &[("r0", 1), ("r1", 0)]);
    assert_eq!(kept_names(&w), ["i0/X"]);
}

#[test]
fn of_three_inverters_in_a_row_the_top_one_stays() {
    let (w, _) = chains(&[("i0", 0, 1), ("i1", 1, 2), ("i2", 2, 3)], &[("r", 3)]);
    assert_eq!(kept_names(&w), ["i0/X"]);
}

#[test]
fn a_leaf_at_each_count_keeps_both_inverters() {
    // r0 is odd and r1 is even from the port: i0 stays for r0, then r1 is odd from i0, so i1
    // stays too.
    let (w, _) = chains(&[("i0", 0, 1), ("i1", 1, 2)], &[("r0", 1), ("r1", 2)]);
    assert_eq!(kept_names(&w), ["i0/X", "i1/X"]);
}

#[test]
fn two_branches_keep_one_inverter_each() {
    let (w, _) = chains(&[("i0", 0, 1), ("i1", 0, 2)], &[("r0", 1), ("r1", 2)]);
    assert_eq!(kept_names(&w), ["i0/X", "i1/X"]);
}

/// The record for a rebuild has `i0` of the sample as a gate with a tree below, the plan of
/// removal finds no inverted sink, and a move of a sink keeps the record.
#[test]
fn the_record_for_a_rebuild_has_the_kept_inverter_as_a_gate() {
    let mut s = build();
    let d = s.db.snapshot().design;
    let (a, kept) =
        sc_ctree::adopt_to_rebuild(&d, &sources(&s), Arc::new(UserData::default())).unwrap();
    let out = pin_of(&s.db, s.i0, "X");
    let input = pin_of(&s.db, s.i0, "A");
    assert_eq!(kept, [out]);
    let rec = a.record;
    assert_eq!(rec.trees().len(), 3);
    let below = rec
        .trees()
        .iter()
        .find(|t| t.root() == Obj::Pin(out))
        .unwrap();
    assert_eq!(below.meta().parent_gate, Some(input.raw()));
    assert_eq!(below.meta().clocks, ["clk"]);
    let r = rec.find(Obj::Pin(input)).unwrap();
    assert_eq!(rec.trees()[r.tree as usize].role(r.node), Role::Gate);
    let plan = sc_ctree::remove::plan(&d, &rec).unwrap();
    assert_eq!(plan.insts, [s.b0]);

    let mut t = s.db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("adopt");
    let mut t = s.db.begin();
    t.place(
        s.r[0],
        Point { x: 400, y: 20 },
        craft_core::geom::Orient::N,
        craft_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = t.commit("move");
    let d = s.db.snapshot().design;
    let rec = sc_ctree::ClockTreeRecord::of(&d).unwrap();
    assert!(rec.is_live());
    assert_eq!(rec.trees().len(), 3);
    let again = sc_ctree::adopt_stopping_at(&d, &sources(&s), Arc::new(UserData::default()), &kept)
        .unwrap();
    assert_eq!(*rec, again.record);
}

/// A buffer marked keep (the boundary buffer of a pin that a constraint names) is a gate of the
/// rebuild: it ends the tree above, its output roots a tree of its own, and the plan of removal
/// leaves it. Without the mark the same buffer is a repeater that goes.
#[test]
fn a_buffer_marked_keep_is_a_gate_of_the_rebuild() {
    let mut s = build();
    let user = || Arc::new(UserData::default());
    let d = s.db.snapshot().design;
    let a = sc_ctree::adopt(&d, &sources(&s), user()).unwrap();
    assert_eq!(sc_ctree::kept_buffers(&d, &a.record).unwrap(), []);
    let (a, kept) = sc_ctree::adopt_to_rebuild(&d, &sources(&s), user()).unwrap();
    assert!(
        sc_ctree::remove::plan(&d, &a.record)
            .unwrap()
            .insts
            .contains(&s.b0)
    );
    let out = pin_of(&s.db, s.b0, "X");
    assert!(!kept.contains(&out));

    let mut t = s.db.begin();
    t.set_inst_keep(s.b0, true).unwrap();
    let _ = t.commit("keep b0");
    let d = s.db.snapshot().design;
    let a = sc_ctree::adopt(&d, &sources(&s), user()).unwrap();
    assert_eq!(sc_ctree::kept_buffers(&d, &a.record).unwrap(), [out]);
    let (a, kept) = sc_ctree::adopt_to_rebuild(&d, &sources(&s), user()).unwrap();
    assert!(kept.contains(&out), "{kept:?}");
    let below = a
        .record
        .trees()
        .iter()
        .find(|t| t.root() == Obj::Pin(out))
        .expect("the output of the kept buffer roots a tree");
    assert_eq!(
        below.meta().parent_gate,
        Some(pin_of(&s.db, s.b0, "A").raw())
    );
    let input = pin_of(&s.db, s.b0, "A");
    let r = a.record.find(Obj::Pin(input)).unwrap();
    assert_eq!(a.record.trees()[r.tree as usize].role(r.node), Role::Gate);
    let plan = sc_ctree::remove::plan(&d, &a.record).unwrap();
    assert!(!plan.insts.contains(&s.b0), "{:?}", plan.insts);
}

#[test]
fn a_clock_on_an_output_port_has_no_tree() {
    let s = build();
    let d = s.db.snapshot().design;
    let mut src = sources(&s);
    src.push(ClockSource {
        clock: "out".into(),
        obj: Some(Obj::Port(s.clk_out)),
    });
    let a = sc_ctree::adopt(&d, &src, Arc::new(UserData::default())).unwrap();
    assert_eq!(a.record.trees().len(), 2);
    assert!(
        a.record
            .trees()
            .iter()
            .all(|t| t.root() != Obj::Port(s.clk_out))
    );
    assert_eq!(a.notes.len(), 1);
    assert_eq!(a.notes[0].code().as_str(), "CTR0009");
    assert!(
        a.notes[0].message.contains("clock `out`"),
        "{}",
        a.notes[0].message
    );
    assert!(
        a.notes[0].message.contains("clk_out"),
        "{}",
        a.notes[0].message
    );
    // The port stays a sink of the tree that drives its net.
    assert!(a.record.find(Obj::Port(s.clk_out)).is_some());

    let only = vec![ClockSource {
        clock: "out".into(),
        obj: Some(Obj::Port(s.clk_out)),
    }];
    let e = sc_ctree::adopt(&d, &only, Arc::new(UserData::default())).unwrap_err();
    assert_eq!(e.code().as_str(), "CTR0010");
}
