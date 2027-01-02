//! Topology edits in a uniquified hierarchy (needs `SC_SKY130_HD`): cells and nets added in a
//! submodule, and module-instance pins moved onto another net, which split and merge flat nets
//! across the hierarchy. Every sync runs with `timing.check_full`, so it equals a fresh timer
//! bit for bit or fails with `TIM0601`, `TIM0602` or `TIM0603`.

#![allow(
    clippy::many_single_char_names,
    reason = "t is a timer, x a transaction, p a pin, n a net"
)]

use craft_core::geom::{Orient, Point};
use craft_core::id::{InstId, ModuleId, NetId, PinId};
use craft_db::{Db, MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;

use crate::Timer;
use crate::cons::fault::{Fault, set};
use crate::incr::edit::tests::{add_sdc_rows, knobs, timer};
use crate::incr::tests::{common, hits};

const SDC: &str = "set_units -time ps -capacitance fF\n\
                   create_clock -name clk -period 2000 -waveform {0 1000} [get_ports clk]\n\
                   set_input_delay 100 -clock clk [get_ports in0]\n\
                   set_input_transition 30 [get_ports in0]\n\
                   set_output_delay 150 -clock clk [get_ports out*]\n\
                   set_load 10 [get_ports out*]\n";

fn cell(n: &str) -> MasterRef {
    MasterRef::LibCell(common::sky130().cell(n).unwrap())
}

/// `top` with the ports `clk`, `in0`, `out0`, `out1`, `out2` and an instance `u1` of `sub`.
///
/// `sub` has the inputs `ck`, `a` and the outputs `y`, `z`: `a -> g1 (inv) -> n1`,
/// `n1 -> g2 (buf) -> f1/D`, `n1 -> g3 (inv) -> y`, `f1/Q -> z`, `ck -> f1/CLK`.
///
/// In `top`: `in0` on net `t_in` with the sinks `u1/a` and `h3/A` (an inverter to `out2`),
/// `clk` on `u1/ck`, `u1/y` on `out0`, `u1/z` through the inverter `h1` to `out1`.
///
/// With `child_first` the child's nets are made before the parent's, so a flat net joined
/// across the boundary has a net of the child as its root, as in a design read bottom-up;
/// otherwise the parent's net is the root. `sdc` is added to the constraints.
fn design_with(child_first: bool, sdc: &str) -> (Db, ModuleId) {
    let libs = common::sky130().clone();
    let (inv, buf, dff) = (
        cell("sky130_fd_sc_hd__inv_1"),
        cell("sky130_fd_sc_hd__buf_1"),
        cell("sky130_fd_sc_hd__dfxtp_1"),
    );
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    let sub = t.add_module("sub");
    t.set_top(Some(top)).unwrap();
    let place = |t: &mut craft_db::Txn<'_>, i: InstId, x: i32| {
        t.place(i, Point { x, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    };
    let leaf = |t: &mut craft_db::Txn<'_>,
                m: ModuleId,
                name: &str,
                c: MasterRef,
                pins: &[(&str, NetId)]| {
        let i = t.add_inst(craft_db::ROOT_SCOPE, name, m, c).unwrap();
        for &(p, n) in pins {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
        i
    };
    let nets = |t: &mut craft_db::Txn<'_>, m: ModuleId, names: &[&str]| -> Vec<NetId> {
        names
            .iter()
            .map(|n| t.add_net(craft_db::ROOT_SCOPE, n, m).unwrap())
            .collect()
    };
    let (child, parent) = (
        ["ck_n", "a_n", "n1", "n2", "y_n", "q_n"],
        ["t_clk", "t_in", "t_y", "t_z", "t_h", "t_h3"],
    );
    let (s, p) = if child_first {
        let s = nets(&mut t, sub, &child);
        (s, nets(&mut t, top, &parent))
    } else {
        let p = nets(&mut t, top, &parent);
        (nets(&mut t, sub, &child), p)
    };
    // The child.
    for (name, dir, n) in [
        ("ck", PortDir::Input, 0),
        ("a", PortDir::Input, 1),
        ("y", PortDir::Output, 4),
        ("z", PortDir::Output, 5),
    ] {
        let p = t.add_port(sub, name, None, dir).unwrap();
        t.connect_port(p, Some(s[n])).unwrap();
    }
    let g1 = leaf(&mut t, sub, "g1", inv, &[("A", s[1]), ("Y", s[2])]);
    let g2 = leaf(&mut t, sub, "g2", buf, &[("A", s[2]), ("X", s[3])]);
    let g3 = leaf(&mut t, sub, "g3", inv, &[("A", s[2]), ("Y", s[4])]);
    let f1 = leaf(
        &mut t,
        sub,
        "f1",
        dff,
        &[("CLK", s[0]), ("D", s[3]), ("Q", s[5])],
    );
    for (k, i) in [g1, g2, g3, f1].into_iter().enumerate() {
        place(&mut t, i, 460 * i32::try_from(k).unwrap());
    }
    // The parent; its inputs are its last ports, as in a design read bottom-up, so the ports
    // that an undo renumbers (a port is numbered after the pin rows) are the inputs.
    for (name, dir, n) in [
        ("out0", PortDir::Output, 2),
        ("out1", PortDir::Output, 4),
        ("out2", PortDir::Output, 5),
        ("clk", PortDir::Input, 0),
        ("in0", PortDir::Input, 1),
    ] {
        let q = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(q, Some(p[n])).unwrap();
    }
    let u1 = t
        .add_inst(craft_db::ROOT_SCOPE, "u1", top, MasterRef::Module(sub))
        .unwrap();
    for (port, n) in [("ck", 0), ("a", 1), ("y", 2), ("z", 3)] {
        let pin = t.add_pin(u1, port).unwrap();
        t.connect(pin, Some(p[n])).unwrap();
    }
    let h1 = leaf(&mut t, top, "h1", inv, &[("A", p[3]), ("Y", p[4])]);
    let h3 = leaf(&mut t, top, "h3", inv, &[("A", p[1]), ("Y", p[5])]);
    place(&mut t, h1, 2300);
    place(&mut t, h3, 2760);
    t.add_constraints(
        "t.sdc",
        "default",
        common::sdc(&format!("{SDC}{sdc}"), "t.sdc"),
    )
    .unwrap();
    let _ = t.commit("hierarchy");
    (db, sub)
}

/// The live instance named `name` in module `m`.
fn inst(db: &Db, m: ModuleId, name: &str) -> InstId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| {
            d.insts.is_alive(i) && *d.insts.parent.get(i.raw()) == m && d.inst_name(i) == name
        })
        .unwrap()
}

/// Pin `pin` of instance `name` in module `m`.
fn pin(db: &Db, m: ModuleId, name: &str, pin: &str) -> PinId {
    let snap = db.snapshot();
    let d = &snap.design;
    d.pins_of(inst(db, m, name))
        .into_iter()
        .find(|p| db.name(*d.pins.port.get(p.raw())) == pin)
        .unwrap()
}

fn top(db: &Db) -> ModuleId {
    db.snapshot().design.top.unwrap()
}

/// Inserts the buffer `name` in module `m` in front of `sinks` (pins of `m`'s instances, all
/// on one net of `m`): its input on their net, its output on a new net of `m` that they move
/// to. One commit.
fn insert(db: &mut Db, m: ModuleId, name: &str, sinks: &[PinId]) {
    let n = (*db.snapshot().design.pins.net.get(sinks[0].raw())).unwrap();
    let mut x = db.begin();
    let b = x
        .add_inst(
            craft_db::ROOT_SCOPE,
            name,
            m,
            cell("sky130_fd_sc_hd__buf_1"),
        )
        .unwrap();
    let out = x
        .add_net(craft_db::ROOT_SCOPE, &format!("{name}_x"), m)
        .unwrap();
    let a = x.add_pin(b, "A").unwrap();
    x.connect(a, Some(n)).unwrap();
    let y = x.add_pin(b, "X").unwrap();
    x.connect(y, Some(out)).unwrap();
    for &p in sinks {
        x.connect(p, Some(out)).unwrap();
    }
    x.place(b, Point { x: 920, y: 2720 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = x.commit("insert buffer");
}

/// Removes the buffer `name` of module `m`: the pins on its output net move to its input net.
fn remove(db: &mut Db, m: ModuleId, name: &str) {
    let (a, y) = (pin(db, m, name, "A"), pin(db, m, name, "X"));
    let snap = db.snapshot();
    let d = &snap.design;
    let (nin, nout) = (*d.pins.net.get(a.raw()), d.pins.net.get(y.raw()).unwrap());
    let sinks: Vec<PinId> = d
        .net_pins()
        .row(nout.index())
        .iter()
        .copied()
        .filter(|&p| p != y)
        .collect();
    let b = inst(db, m, name);
    let mut x = db.begin();
    for p in sinks {
        x.connect(p, nin).unwrap();
    }
    x.delete_inst(b).unwrap();
    let _ = x.commit("remove buffer");
}

fn sync(t: &mut Timer, db: &Db) {
    t.sync_db(db, &Job::new(None)).unwrap();
}

/// A checked timer of a fresh design and the child module.
fn start() -> (Db, ModuleId, Timer) {
    start_with(true, "")
}

fn start_with(child_first: bool, sdc: &str) -> (Db, ModuleId, Timer) {
    let (db, sub) = design_with(child_first, sdc);
    let t = timer(&db, &knobs(0.1, 1.0));
    (db, sub, t)
}

/// Connects pin `p` to net `n` (or none) in one commit.
fn connect(db: &mut Db, p: PinId, n: Option<NetId>) {
    let mut x = db.begin();
    x.connect(p, n).unwrap();
    let _ = x.commit("connect");
}

fn net_of(db: &Db, p: PinId) -> Option<NetId> {
    *db.snapshot().design.pins.net.get(p.raw())
}

/// Rebuilds and topology patches so far.
fn counts(t: &Timer) -> (u64, u64) {
    let s = t.incr_stats();
    (s.rebuilds, s.topology)
}

#[test]
fn a_buffer_in_a_submodule_is_patched_and_so_are_its_removal_undo_and_redo() {
    let (mut db, sub, mut t) = start();
    let g2a = pin(&db, sub, "g2", "A");
    insert(&mut db, sub, "b1", &[g2a]);
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 1), "{:?}", t.incr_stats());
    remove(&mut db, sub, "b1");
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 2), "{:?}", t.incr_stats());
    db.undo().unwrap();
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 3), "{:?}", t.incr_stats());
    db.undo().unwrap();
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 4), "{:?}", t.incr_stats());
    db.redo().unwrap();
    sync(&mut t, &db);
    db.redo().unwrap();
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 6), "{:?}", t.incr_stats());
}

#[test]
fn a_buffer_on_a_parent_net_that_moves_a_module_pin_is_patched() {
    let (mut db, _, mut t) = start();
    let top = top(&db);
    // `t_in` and the child's `a_n` are one flat net; the buffer takes `u1/a` off it, so the
    // child's side joins the new net of the buffer and the flat net splits in two.
    let ua = pin(&db, top, "u1", "a");
    insert(&mut db, top, "pb", &[ua]);
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 1), "{:?}", t.incr_stats());
    // The undo moves the pin back: the two flat nets join again.
    db.undo().unwrap();
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 2), "{:?}", t.incr_stats());
    db.redo().unwrap();
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 3), "{:?}", t.incr_stats());
    // Its removal joins them as well.
    remove(&mut db, top, "pb");
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 4), "{:?}", t.incr_stats());
}

#[test]
fn a_buffer_on_a_parent_net_with_a_leaf_and_a_module_pin_is_patched() {
    let (mut db, _, mut t) = start();
    let top = top(&db);
    // Both sinks of `t_in` move: the leaf `h3/A` and the module pin `u1/a`.
    let (ua, h3a) = (pin(&db, top, "u1", "a"), pin(&db, top, "h3", "A"));
    insert(&mut db, top, "pb", &[h3a, ua]);
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 1), "{:?}", t.incr_stats());
    // A buffer in the child on the output side: the flat net of `u1/y` and `out0`.
    let sub = *db
        .snapshot()
        .design
        .insts
        .master
        .get(inst(&db, top, "u1").raw());
    let MasterRef::Module(sub) = sub else {
        panic!("u1 is a module instance")
    };
    let g3y = pin(&db, sub, "g3", "Y");
    let yn = (*db.snapshot().design.pins.net.get(g3y.raw())).unwrap();
    let mut x = db.begin();
    let n = x.add_net(craft_db::ROOT_SCOPE, "g3y_new", sub).unwrap();
    x.connect(g3y, Some(n)).unwrap();
    let b = x
        .add_inst(
            craft_db::ROOT_SCOPE,
            "cb",
            sub,
            cell("sky130_fd_sc_hd__buf_1"),
        )
        .unwrap();
    let a = x.add_pin(b, "A").unwrap();
    x.connect(a, Some(n)).unwrap();
    let y = x.add_pin(b, "X").unwrap();
    x.connect(y, Some(yn)).unwrap();
    x.place(
        b,
        Point { x: 1380, y: 2720 },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("buffer the child output");
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 2), "{:?}", t.incr_stats());
    db.undo().unwrap();
    sync(&mut t, &db);
    db.undo().unwrap();
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 4), "{:?}", t.incr_stats());
}

/// Punches an input `p` into `sub` and its instance `u1`, on the net `tin` in the parent and a
/// new net in the child, in one commit. With `pin_first` the pin and the net are made
/// before the port.
fn punch(db: &mut Db, sub: ModuleId, tin: NetId, dir: PortDir) {
    let u1 = inst(db, top(db), "u1");
    let mut x = db.begin();
    let n = x.add_net(craft_db::ROOT_SCOPE, "p_n", sub).unwrap();
    let q = x.add_port(sub, "p", None, dir).unwrap();
    x.connect_port(q, Some(n)).unwrap();
    let pp = x.add_pin(u1, "p").unwrap();
    x.connect(pp, Some(tin)).unwrap();
    let _ = x.commit("punch");
}

fn tin(db: &Db) -> NetId {
    net_of(db, pin(db, top(db), "h3", "A")).unwrap()
}

#[test]
fn a_port_punched_into_a_submodule_is_patched_and_so_is_its_undo_and_redo() {
    let (mut db, sub, mut t) = start();
    let tin = tin(&db);
    punch(&mut db, sub, tin, PortDir::Input);
    sync(&mut t, &db);
    let s = t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.rebuilds_topology, s.topology, s.nets_rejoined),
        (0, 0, 1, 1),
        "{s:?}"
    );
    assert_eq!(s.ports_patched, 1, "{s:?}");
    db.undo().unwrap();
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 2), "{:?}", t.incr_stats());
    db.redo().unwrap();
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 3), "{:?}", t.incr_stats());
    assert_eq!(t.incr_stats().ports_patched, 3, "{:?}", t.incr_stats());
}

fn net_named(db: &Db, m: ModuleId, name: &str) -> NetId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.nets.len())
        .map(NetId::new)
        .find(|&n| d.nets.is_alive(n) && *d.nets.parent.get(n.raw()) == m && d.net_name(n) == name)
        .unwrap()
}

/// A cell of the child that reads the punched port, and a cell of the child that drives it
/// as an output.
#[test]
fn a_punched_port_that_a_child_cell_uses_is_patched() {
    let (mut db, sub, mut t) = start();
    let tin = tin(&db);
    punch(&mut db, sub, tin, PortDir::Input);
    sync(&mut t, &db);
    let p_n = net_named(&db, sub, "p_n");
    let g1a = pin(&db, sub, "g1", "A");
    connect(&mut db, g1a, Some(p_n));
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 2), "{:?}", t.incr_stats());
    db.undo().unwrap();
    sync(&mut t, &db);
    db.undo().unwrap();
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 4), "{:?}", t.incr_stats());
}

/// The pin is added before its port exists, and a second port of the same name does not
/// change the join; the port then joins the pin that was waiting.
#[test]
fn a_port_added_after_its_pin_and_a_port_of_the_same_name_are_patched() {
    let (mut db, sub, mut t) = start();
    let (u1, tin) = (inst(&db, top(&db), "u1"), tin(&db));
    let mut x = db.begin();
    let pp = x.add_pin(u1, "p").unwrap();
    x.connect(pp, Some(tin)).unwrap();
    let _ = x.commit("pin first");
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 1), "{:?}", t.incr_stats());
    let mut x = db.begin();
    let n = x.add_net(craft_db::ROOT_SCOPE, "p_n", sub).unwrap();
    let q = x.add_port(sub, "p", None, PortDir::Input).unwrap();
    x.connect_port(q, Some(n)).unwrap();
    let _ = x.commit("port");
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 2), "{:?}", t.incr_stats());
    let mut x = db.begin();
    let m = x.add_net(craft_db::ROOT_SCOPE, "p_m", sub).unwrap();
    let q2 = x.add_port(sub, "p", None, PortDir::Input).unwrap();
    x.connect_port(q2, Some(m)).unwrap();
    let _ = x.commit("second port");
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 3), "{:?}", t.incr_stats());
    for k in 4..=6 {
        db.undo().unwrap();
        sync(&mut t, &db);
        assert_eq!(counts(&t), (0, k), "{:?}", t.incr_stats());
    }
}

/// Of two ports of one name the first stands for it. When the first leaves its net the second
/// stands for the name: the join moves to the net of the second, with no rebuild. Its undo
/// moves it back.
#[test]
fn the_first_port_of_a_name_leaving_while_a_second_stays_is_patched() {
    let (mut db, sub, mut t) = start();
    let (u1, tin) = (inst(&db, top(&db), "u1"), tin(&db));
    let mut x = db.begin();
    let n1 = x.add_net(craft_db::ROOT_SCOPE, "p_n", sub).unwrap();
    let n2 = x.add_net(craft_db::ROOT_SCOPE, "p_m", sub).unwrap();
    let q1 = x.add_port(sub, "p", None, PortDir::Input).unwrap();
    x.connect_port(q1, Some(n1)).unwrap();
    let q2 = x.add_port(sub, "p", None, PortDir::Input).unwrap();
    x.connect_port(q2, Some(n2)).unwrap();
    let pp = x.add_pin(u1, "p").unwrap();
    x.connect(pp, Some(tin)).unwrap();
    let _ = x.commit("two ports and a pin");
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 1), "{:?}", t.incr_stats());
    let mut x = db.begin();
    x.connect_port(q1, None).unwrap();
    let _ = x.commit("the first port leaves its net");
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 2), "{:?}", t.incr_stats());
    db.undo().unwrap();
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 3), "{:?}", t.incr_stats());
    let mut x = db.begin();
    x.connect_port(q2, None).unwrap();
    let _ = x.commit("the second port leaves its net");
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 4), "{:?}", t.incr_stats());
}

/// A punch of a bus bit: the pin and the port of bit 3 join, the pin of bit 4 has no port of
/// its bit and joins nothing.
#[test]
fn a_port_punched_for_a_bus_bit_is_patched() {
    let (mut db, sub, mut t) = start();
    let (u1, tin) = (inst(&db, top(&db), "u1"), tin(&db));
    let other = net_of(&db, pin(&db, top(&db), "h1", "A")).unwrap();
    let mut x = db.begin();
    let n = x.add_net(craft_db::ROOT_SCOPE, "b3", sub).unwrap();
    let q = x.add_port(sub, "b", Some(3), PortDir::Input).unwrap();
    x.connect_port(q, Some(n)).unwrap();
    let p3 = x.add_pin_bit(u1, "b", Some(3)).unwrap();
    x.connect(p3, Some(tin)).unwrap();
    let p4 = x.add_pin_bit(u1, "b", Some(4)).unwrap();
    x.connect(p4, Some(other)).unwrap();
    let _ = x.commit("bus punch");
    sync(&mut t, &db);
    let s = t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.topology, s.ports_patched),
        (0, 1, 1),
        "{s:?}"
    );
    // The port of bit 4 comes later and takes the waiting pin.
    let mut x = db.begin();
    let n4 = x.add_net(craft_db::ROOT_SCOPE, "b4", sub).unwrap();
    let q4 = x.add_port(sub, "b", Some(4), PortDir::Input).unwrap();
    x.connect_port(q4, Some(n4)).unwrap();
    let _ = x.commit("bit 4");
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 2), "{:?}", t.incr_stats());
    db.undo().unwrap();
    sync(&mut t, &db);
    db.undo().unwrap();
    sync(&mut t, &db);
    assert_eq!(counts(&t), (0, 4), "{:?}", t.incr_stats());
}

/// A port punched into the top module is an endpoint of the graph: the timer is built again.
#[test]
fn a_port_added_to_the_top_module_rebuilds_the_topology() {
    let (mut db, _, mut t) = start();
    let top = top(&db);
    let mut x = db.begin();
    let n = x.add_net(craft_db::ROOT_SCOPE, "extra", top).unwrap();
    let q = x.add_port(top, "extra", None, PortDir::Input).unwrap();
    x.connect_port(q, Some(n)).unwrap();
    let _ = x.commit("top port");
    sync(&mut t, &db);
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.rebuilds_topology), (1, 1), "{s:?}");
}

#[test]
fn a_split_moves_either_piece_whichever_net_is_the_root() {
    for child_first in [true, false] {
        let (mut db, _, mut t) = start_with(child_first, "");
        let top = top(&db);
        let (ua, h3a) = (pin(&db, top, "u1", "a"), pin(&db, top, "h3", "A"));
        insert(&mut db, top, "pb", &[ua]);
        sync(&mut t, &db);
        insert(&mut db, top, "pc", &[h3a]);
        sync(&mut t, &db);
        remove(&mut db, top, "pb");
        sync(&mut t, &db);
        let s = t.incr_stats();
        assert_eq!(
            (s.rebuilds, s.topology, s.nets_rejoined),
            (0, 3, 2),
            "{s:?}"
        );
        // Whichever side holds the root, one piece of the split takes a place in the middle
        // of the order: the nets after it are numbered again.
        assert!(s.nets_renumbered > 0, "{s:?}");
    }
}

#[test]
fn a_module_pin_connected_from_and_to_no_net_is_patched() {
    let (mut db, _, mut t) = start();
    let top = top(&db);
    let ua = pin(&db, top, "u1", "a");
    let n = net_of(&db, ua);
    connect(&mut db, ua, None);
    sync(&mut t, &db);
    connect(&mut db, ua, n);
    sync(&mut t, &db);
    db.undo().unwrap();
    sync(&mut t, &db);
    db.redo().unwrap();
    sync(&mut t, &db);
    let s = t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.topology, s.nets_rejoined),
        (0, 4, 4),
        "{s:?}"
    );
}

#[test]
fn two_module_pins_that_swap_their_nets_keep_the_roots_and_the_indices() {
    let (mut db, _, mut t) = start();
    let top = top(&db);
    let (uy, uz) = (pin(&db, top, "u1", "y"), pin(&db, top, "u1", "z"));
    let (ny, nz) = (net_of(&db, uy), net_of(&db, uz));
    let mut x = db.begin();
    x.connect(uy, nz).unwrap();
    x.connect(uz, ny).unwrap();
    let _ = x.commit("swap");
    sync(&mut t, &db);
    db.undo().unwrap();
    sync(&mut t, &db);
    let s = t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.topology, s.nets_rejoined, s.nets_renumbered),
        (0, 2, 2, 0),
        "{s:?}"
    );
}

#[test]
fn a_net_a_lookup_returned_keeps_its_entry_through_a_renumbering() {
    // `t_h` comes after the flat net that splits, so the split numbers it again; a later
    // buffer on it touches a net of a `-through` list, so the resolution is built again.
    let (mut db, _, mut t) = start_with(true, "set_false_path -through [get_nets t_h]\n");
    let top = top(&db);
    let ua = pin(&db, top, "u1", "a");
    insert(&mut db, top, "pb", &[ua]);
    sync(&mut t, &db);
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    assert!(s.nets_renumbered > 0, "{s:?}");
    let snap = db.snapshot();
    let d = &snap.design;
    let th = (0..d.nets.len())
        .map(NetId::new)
        .find(|&n| d.net_name(n) == "t_h")
        .unwrap();
    let h1y = pin(&db, top, "h1", "Y");
    let mut x = db.begin();
    let b = x
        .add_inst(
            craft_db::ROOT_SCOPE,
            "tb",
            top,
            cell("sky130_fd_sc_hd__buf_1"),
        )
        .unwrap();
    let n = x.add_net(craft_db::ROOT_SCOPE, "tb_a", top).unwrap();
    x.connect(h1y, Some(n)).unwrap();
    let a = x.add_pin(b, "A").unwrap();
    x.connect(a, Some(n)).unwrap();
    let y = x.add_pin(b, "X").unwrap();
    x.connect(y, Some(th)).unwrap();
    x.place(
        b,
        Point { x: 1840, y: 2720 },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    let _ = x.commit("buffer t_h");
    sync(&mut t, &db);
    let s = t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.rebuilds_resolution, s.resolution_patched),
        (0, 0, 1),
        "{s:?}"
    );
}

#[test]
fn check_full_reports_tim0603_for_nets_in_another_order() {
    let (mut db, sub, mut t) = start();
    // A graph that is whole but has two nets in each other's place.
    t.corrupt_net_order(0, 1);
    let f1 = inst(&db, sub, "f1");
    let mut x = db.begin();
    x.place(f1, Point { x: 460, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = x.commit("move");
    let e = t.sync_db(&db, &Job::new(None)).unwrap_err();
    assert_eq!(*e.code(), crate::codes::GRAPH_MISMATCH);
    assert!(e.message.starts_with("the index of net "), "{}", e.message);
}

/// `top` with the input `in0` on net `t_a`, read by `u1/a` and the inverter `h` (to `out1`);
/// `u1` is an instance of `mid`, which passes `a` to `u2/a` and `u2/y` to `y`; `u2` is an
/// instance of `leaf`, an inverter `g` from `a` to `y`; `u1/y` drives `out0`. A flat net runs
/// through two module boundaries on each side.
fn two_levels() -> Db {
    let inv = cell("sky130_fd_sc_hd__inv_1");
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    let top = t.add_module("top");
    let mid = t.add_module("mid");
    let leaf = t.add_module("leaf");
    t.set_top(Some(top)).unwrap();
    let port = |t: &mut craft_db::Txn<'_>, m: ModuleId, name: &str, dir: PortDir, n: NetId| {
        let p = t.add_port(m, name, None, dir).unwrap();
        t.connect_port(p, Some(n)).unwrap();
    };
    let inst = |t: &mut craft_db::Txn<'_>,
                m: ModuleId,
                name: &str,
                c: MasterRef,
                pins: &[(&str, NetId)]| {
        let i = t.add_inst(craft_db::ROOT_SCOPE, name, m, c).unwrap();
        for &(p, n) in pins {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
        i
    };
    let (la, ly) = (
        t.add_net(craft_db::ROOT_SCOPE, "la", leaf).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "ly", leaf).unwrap(),
    );
    port(&mut t, leaf, "a", PortDir::Input, la);
    port(&mut t, leaf, "y", PortDir::Output, ly);
    let g = inst(&mut t, leaf, "g", inv, &[("A", la), ("Y", ly)]);
    let (ma, my) = (
        t.add_net(craft_db::ROOT_SCOPE, "ma", mid).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "my", mid).unwrap(),
    );
    port(&mut t, mid, "a", PortDir::Input, ma);
    port(&mut t, mid, "y", PortDir::Output, my);
    inst(
        &mut t,
        mid,
        "u2",
        MasterRef::Module(leaf),
        &[("a", ma), ("y", my)],
    );
    let (ta, ty, th) = (
        t.add_net(craft_db::ROOT_SCOPE, "t_a", top).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "t_y", top).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "t_h", top).unwrap(),
    );
    port(&mut t, top, "out0", PortDir::Output, ty);
    port(&mut t, top, "out1", PortDir::Output, th);
    port(&mut t, top, "in0", PortDir::Input, ta);
    inst(
        &mut t,
        top,
        "u1",
        MasterRef::Module(mid),
        &[("a", ta), ("y", ty)],
    );
    let h = inst(&mut t, top, "h", inv, &[("A", ta), ("Y", th)]);
    for (i, x) in [(g, 0), (h, 460)] {
        t.place(i, Point { x, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    t.add_constraints(
        "t.sdc",
        "default",
        common::sdc(
            "set_units -time ps -capacitance fF\nset_load 10 [get_ports out*]\n",
            "t.sdc",
        ),
    )
    .unwrap();
    let _ = t.commit("two levels");
    db
}

#[test]
fn splits_through_two_module_boundaries_are_patched() {
    let mut db = two_levels();
    let mut t = timer(&db, &knobs(0.1, 1.0));
    let top = top(&db);
    let snap = db.snapshot();
    let d = &snap.design;
    let mid = (0..d.modules.len())
        .map(ModuleId::new)
        .find(|&m| db.name(*d.modules.name.get(m.raw())) == "mid")
        .unwrap();
    // In front of `u1/a` in `top`: the nets of `mid` and `leaf` follow the module pin.
    let ua = pin(&db, top, "u1", "a");
    insert(&mut db, top, "pb", &[ua]);
    sync(&mut t, &db);
    // In front of `u2/a` in `mid`: a split one level down.
    let u2a = pin(&db, mid, "u2", "a");
    insert(&mut db, mid, "mb", &[u2a]);
    sync(&mut t, &db);
    db.undo().unwrap();
    sync(&mut t, &db);
    db.undo().unwrap();
    sync(&mut t, &db);
    db.redo().unwrap();
    sync(&mut t, &db);
    let s = t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.topology, s.nets_rejoined),
        (0, 5, 5),
        "{s:?}"
    );
}

/// A checked timer of the hierarchy whose module pin `u1/z` is on no net, with the constraints
/// `sdc` that name it and the rows of the flow that declare it missing.
fn start_with_z_unconnected(sdc: &str) -> (Db, Timer) {
    let (mut db, _) = design_with(true, "");
    let top = top(&db);
    let uz = pin(&db, top, "u1", "z");
    connect(&mut db, uz, None);
    add_sdc_rows(&mut db, sdc, &["u1/z", "get_pins*"]);
    let t = timer(&db, &knobs(0.1, 1.0));
    (db, t)
}

/// Connects `u1/z` to `t_z` and returns the number of rebuilds of the resolution, or the code
/// of the error of the sync.
fn connect_z(sdc: &str) -> Result<u64, String> {
    let (mut db, mut t) = start_with_z_unconnected(sdc);
    let top = top(&db);
    let (uz, tz) = (pin(&db, top, "u1", "z"), net_named(&db, top, "t_z"));
    connect(&mut db, uz, Some(tz));
    t.sync_db(&db, &Job::new(None))
        .map_err(|e| e.code().as_str().to_owned())?;
    Ok(hits(&t.incr_stats()))
}

/// A module pin that an edit connects (from no net) appears as a hierarchy pin that a lookup
/// of its name found nothing for: the name is a hit, though no net of the log is touched.
#[test]
fn a_hierarchy_pin_that_appears_is_a_hit_of_its_name() {
    let sdc = "set_false_path -through [get_pins u1/z]\n";
    assert_eq!(connect_z(sdc), Ok(1));
    let _on = set(Fault::HierNamesDropped);
    assert_eq!(connect_z(sdc), Err("TIM0609".to_owned()));
}

/// The same for a query that reads the connectivity of the hierarchy pin.
#[test]
fn a_hierarchy_pin_that_appears_is_a_hit_for_a_relational_query_too() {
    let sdc = "set_false_path -through [get_pins -leaf -of_objects [get_pins u1/z]]\n";
    assert_eq!(connect_z(sdc), Ok(1));
    let _on = set(Fault::HierNamesDropped);
    assert_eq!(connect_z(sdc), Err("TIM0609".to_owned()));
}

/// A flat net that an edit joins from a net the lookup found nothing for has several names;
/// the lookup by the second is a hit.
#[test]
fn a_net_joined_from_a_new_net_is_found_by_each_of_its_names() {
    let run = || -> Result<u64, String> {
        let (mut db, _) = design_with(true, "");
        add_sdc_rows(
            &mut db,
            "set_false_path -through [get_nets zn]\n",
            &["zn", "get_nets*"],
        );
        let mut t = timer(&db, &knobs(0.1, 1.0));
        let top = top(&db);
        let ua = pin(&db, top, "u1", "a");
        let mut x = db.begin();
        let zn = x.add_net(craft_db::ROOT_SCOPE, "zn", top).unwrap();
        x.connect(ua, Some(zn)).unwrap();
        let _ = x.commit("new net");
        t.sync_db(&db, &Job::new(None))
            .map_err(|e| e.code().as_str().to_owned())?;
        Ok(hits(&t.incr_stats()))
    };
    assert_eq!(run(), Ok(1));
    let _on = set(Fault::FirstNameOnly);
    assert_eq!(run(), Err("TIM0609".to_owned()));
}

/// 30 edits of the hierarchy from a fixed seed (buffers in the child and the parent, their
/// removal, `u1/z` taken off its net and back, a punched port) under constraints of
/// every form that reaches into the hierarchy. Every sync equals a fresh timer and a global
/// resolution (the diagnostics included), or the run is the error of a sync.
fn hier_run() -> Result<(crate::incr::IncrStats, String), String> {
    let (mut db, sub) = design_with(true, "");
    add_sdc_rows(
        &mut db,
        "set_false_path -through [get_pins u1/y]\n\
         set_false_path -through [get_nets t_h]\n\
         set_false_path -through [get_cells -hierarchical -filter \"full_name =~ u1/b*\" *]\n\
         set_false_path -through [get_pins -leaf -filter {@pin_direction == in} \
             -of_objects [get_nets -segments -of_objects [get_pins u1/f1/Q]]]\n\
         set_false_path -through [get_pins u1/z]\n\
         set_false_path -through [get_pins -leaf -of_objects [get_pins u1/z]]\n",
        &["u1/z", "get_pins*", "get_cells*/b*"],
    );
    let mut t = timer(&db, &knobs(0.1, 1.0));
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let top = top(&db);
    let mut live: Vec<(ModuleId, String)> = Vec::new();
    for step in 0..30_usize {
        match step {
            5 => {
                let uz = pin(&db, top, "u1", "z");
                connect(&mut db, uz, None);
            }
            11 => {
                let (uz, tz) = (pin(&db, top, "u1", "z"), net_named(&db, top, "t_z"));
                connect(&mut db, uz, Some(tz));
            }
            17 => {
                let tin = tin(&db);
                punch(&mut db, sub, tin, PortDir::Input);
            }
            _ => {
                let r = next();
                if r % 3 == 0 && !live.is_empty() {
                    let (m, name) = live.remove(usize::try_from(r >> 8).unwrap() % live.len());
                    remove(&mut db, m, &name);
                } else if r % 3 == 1 {
                    let name =
                        format!("{}{step}", ["b", "w"][usize::try_from(r >> 8).unwrap() % 2]);
                    let p = pin(&db, sub, "g2", "A");
                    insert(&mut db, sub, &name, &[p]);
                    live.push((sub, name));
                } else {
                    let name = format!("pb{step}");
                    let h3a = pin(&db, top, "h3", "A");
                    insert(&mut db, top, &name, &[h3a]);
                    live.push((top, name));
                }
            }
        }
        t.sync_db(&db, &Job::new(None))
            .map_err(|e| format!("{}: {}", e.code().as_str(), e.message))?;
    }
    Ok((t.incr_stats(), format!("{:?}", t.resolved())))
}

/// The hierarchy run is sound, and it keeps the resolution at times.
#[test]
fn random_edits_of_the_hierarchy_keep_or_rebuild_the_resolution_soundly() {
    let (s, _) = hier_run().unwrap();
    assert!(
        s.resolution_kept > 0 && s.resolution_patched > 0 && s.rebuilds_resolution > 0,
        "{s:?}"
    );
}

/// The hierarchy run is the same at 1, 8 and 16 threads.
#[test]
fn the_hierarchy_run_is_identical_at_any_thread_count() {
    let one = craft_kernel::run_at(1, || hier_run().unwrap()).unwrap();
    for threads in [8, 16] {
        let again = craft_kernel::run_at(threads, || hier_run().unwrap()).unwrap();
        assert!(again == one, "{threads} threads differ from 1 thread");
    }
}

/// The pin `u1/p` that a punch adds to the instance is named by a lookup that found nothing.
fn punch_p(fault: Option<Fault>) -> Result<u64, String> {
    let (mut db, sub) = design_with(true, "");
    add_sdc_rows(
        &mut db,
        "set_false_path -through [get_pins u1/p]\n",
        &["u1/p", "get_pins*"],
    );
    let mut t = timer(&db, &knobs(0.1, 1.0));
    let tin = tin(&db);
    punch(&mut db, sub, tin, PortDir::Input);
    let _on = fault.map(set);
    t.sync_db(&db, &Job::new(None))
        .map_err(|e| format!("{}: {}", e.code().as_str(), e.message))?;
    Ok(hits(&t.incr_stats()))
}

/// A punched port adds a pin to the instance: its name is a hit of the names of the boundary
/// that the edit reports.
#[test]
fn a_punched_port_is_a_hit_of_the_name_of_the_pin_it_adds() {
    assert_eq!(punch_p(None), Ok(1));
    let e = punch_p(Some(Fault::HierNamesDropped)).unwrap_err();
    assert!(e.starts_with("TIM0609"), "{e}");
}

/// A flat net that a lookup returned and an edit dissolves (the buffer on a parent net that
/// split it is removed, and the two pieces join) is a hit, patched like any other: the log is
/// read in the old numbering of the flat nets, before they are numbered again.
#[test]
fn a_dissolved_listed_net_is_patched() {
    let go = |fault: Option<Fault>| {
        let (mut db, _, mut t) = start_with(true, "set_false_path -through [get_nets t_in]\n");
        let top = top(&db);
        let ua = pin(&db, top, "u1", "a");
        insert(&mut db, top, "pb", &[ua]);
        sync(&mut t, &db);
        remove(&mut db, top, "pb");
        let _on = fault.map(set);
        sync(&mut t, &db);
        t.incr_stats()
    };
    let s = go(None);
    assert_eq!(
        (s.rebuilds, s.rebuilds_resolution, s.resolution_patched),
        (0, 0, 2),
        "{s:?}"
    );
    let s = go(Some(Fault::PatchDissolvedRebuilds));
    assert_eq!(
        (s.rebuilds, s.rebuilds_resolution, s.resolution_patched),
        (1, 1, 1),
        "{s:?}"
    );
}
