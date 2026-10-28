//! Topology edits on the small sky130 design of `incr::tests` (needs `SC_SKY130_HD`): every
//! sync runs with `timing.check_full`, so it equals a fresh timer bit for bit or fails with
//! `TIM0601` or `TIM0602`.

#![allow(
    clippy::many_single_char_names,
    reason = "t is a timer, f a fresh one, g a graph, v a vertex"
)]

use sc_core::geom::{Orient, Point};
use sc_core::id::{InstId, NetId, PinId};
use sc_db::{Db, MasterRef, PlaceStatus};
use sc_kernel::Job;

use crate::incr::tests::{chain, common};
use crate::{El, Scenario, Timer, TimingKnobs, WireKnobs};

/// `timing.check_full` on, with the spare fraction and the overflow bound given.
fn knobs(spare: f64, rebuild: f64) -> TimingKnobs {
    TimingKnobs {
        check_full: true,
        level_spare: spare,
        overflow_rebuild: rebuild,
        ..TimingKnobs::default()
    }
}

/// A timer of `db`, up to date.
fn timer(db: &Db, k: &TimingKnobs) -> Timer {
    let (mut t, _) = Timer::from_db(db, k, &WireKnobs::default(), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    t
}

/// The instance named `name`.
fn inst(db: &Db, name: &str) -> InstId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && db.name(*d.insts.name.get(i.raw())) == name)
        .unwrap()
}

/// Pin `pin` of instance `name`.
fn pin(db: &Db, name: &str, pin: &str) -> PinId {
    let snap = db.snapshot();
    let d = &snap.design;
    d.pins_of(inst(db, name))
        .into_iter()
        .find(|p| db.name(*d.pins.port.get(p.raw())) == pin)
        .unwrap()
}

/// The net of a pin.
fn net(db: &Db, p: PinId) -> NetId {
    (*db.snapshot().design.pins.net.get(p.raw())).unwrap()
}

/// Inserts the buffer `name` in front of the pins `sinks` (instance, pin): its input on their
/// net, its output on a new net that they move to. One commit.
fn insert_buffer(db: &mut Db, name: &str, sinks: &[(&str, &str)]) {
    let buf = common::sky130().cell("sky130_fd_sc_hd__buf_1").unwrap();
    let pins: Vec<PinId> = sinks.iter().map(|&(i, p)| pin(db, i, p)).collect();
    let n = net(db, pins[0]);
    let mut x = db.begin();
    let top = x.design().top.unwrap();
    let b = x.add_inst(name, top, MasterRef::LibCell(buf)).unwrap();
    let out = x.add_net(&format!("{name}_x"), top).unwrap();
    let a = x.add_pin(b, "A").unwrap();
    x.connect(a, Some(n)).unwrap();
    let y = x.add_pin(b, "X").unwrap();
    x.connect(y, Some(out)).unwrap();
    for p in pins {
        x.connect(p, Some(out)).unwrap();
    }
    x.place(b, Point { x: 920, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = x.commit("insert buffer");
}

/// Removes the buffer `name`: the pins on its output net move to the net of its input. One
/// commit.
fn remove_buf(db: &mut Db, name: &str) {
    let (a, y) = (pin(db, name, "A"), pin(db, name, "X"));
    let (nin, nout) = (net(db, a), net(db, y));
    let snap = db.snapshot();
    let sinks: Vec<PinId> = snap
        .design
        .net_pins()
        .row(nout.index())
        .iter()
        .copied()
        .filter(|&p| p != y)
        .collect();
    let b = inst(db, name);
    let mut x = db.begin();
    for p in sinks {
        x.connect(p, Some(nin)).unwrap();
    }
    x.delete_inst(b).unwrap();
    let _ = x.commit("remove buffer");
}

/// The setup and hold slacks of the named pins, as bits, and the worst slacks.
fn slacks(t: &mut Timer, names: &[&str]) -> Vec<u64> {
    let mut out = Vec::new();
    for n in names {
        let v = t.vertex(n).unwrap();
        for el in El::ALL {
            let s = t.slack(v, Scenario(0), el).unwrap();
            out.extend(s.into_iter().flatten().map(f64::to_bits));
        }
    }
    for el in El::ALL {
        let (w, tns) = t.wns_tns(Scenario(0), el).unwrap();
        out.extend([w.map_or(u64::MAX, f64::to_bits), tns.to_bits()]);
    }
    out
}

const PINS: [&str; 4] = ["out0", "out1", "f1/D", "g3/A"];

/// A fresh timer of `db` reads what `t` reads.
fn assert_fresh(t: &mut Timer, db: &Db) {
    let mut f = timer(db, &TimingKnobs::default());
    assert_eq!(slacks(t, &PINS), slacks(&mut f, &PINS));
}

/// The pins of a new buffer take the spare slots of their levels; the pins behind it, whose
/// level moves up by two, go to the overflow lists of their new levels and keep their IDs.
#[test]
fn buffer_insert_uses_spare_slot() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let y = t.vertex("g3/Y").unwrap();
    let before = t.graph().vlevel[y.0 as usize];
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    let g = t.graph();
    for name in ["b1/A", "b1/X"] {
        let v = t.vertex(name).unwrap().0;
        let l = g.vlevel[v as usize] as usize;
        assert!(
            g.level_range(l).contains(&v),
            "{name} is vertex {v}, outside the range of its level {l}: {:?}",
            g.level_start
        );
    }
    assert_eq!(t.vertex("g3/Y"), Some(y));
    let l = g.vlevel[y.0 as usize];
    assert_eq!(l, before + 2);
    assert!(g.overflow[l as usize].contains(&y.0));
    assert_fresh(&mut t, &db);
}

/// Without spare slots the pins of a new buffer go to the overflow lists past the last level
/// range, and the values are those of a fresh timer.
#[test]
fn buffer_insert_without_spare_goes_to_overflow() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.0, 1.0));
    let end = *t.graph().level_start.last().unwrap();
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    let g = t.graph();
    for name in ["b1/A", "b1/X"] {
        let v = t.vertex(name).unwrap().0;
        assert!(
            v >= end,
            "{name} is vertex {v}, inside the ranges ending at {end}"
        );
        assert!(g.overflow[g.vlevel[v as usize] as usize].contains(&v));
    }
    assert!(g.overflow_len() >= 2, "{}", g.overflow_len());
    assert_fresh(&mut t, &db);
}

/// An overflow past `timing.overflow_rebuild` of the vertices builds the timer again at the
/// sync, which renumbers the graph; `update_full` renumbers a graph with any overflow.
#[test]
fn overflow_threshold_triggers_rebuild() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.0, 0.01));
    let mut u = timer(&db, &knobs(0.0, 1.0));
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!(
        (s.rebuilds, s.rebuilds_overflow, s.topology),
        (1, 1, 0),
        "{s:?}"
    );
    assert_eq!(t.graph().overflow_len(), 0);
    assert_fresh(&mut t, &db);
    // Under the bound the sync patches, and a full update renumbers.
    u.sync(&db, &Job::new(None)).unwrap();
    assert!(u.graph().overflow_len() > 0);
    assert_eq!(u.incr_stats().rebuilds, 0);
    u.update_full(&Job::new(None)).unwrap();
    assert_eq!(u.graph().overflow_len(), 0);
    let s = u.incr_stats();
    assert_eq!((s.rebuilds, s.rebuilds_overflow), (1, 1), "{s:?}");
    assert_fresh(&mut u, &db);
}

/// Removing the buffer `g2` in front of the flop: its vertices become spare slots, `f1/D`
/// moves down two levels, and the values are those of a fresh timer. Inserting a buffer then
/// takes the freed slots.
#[test]
fn remove_buffer() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    let d = t.vertex("f1/D").unwrap();
    let before = t.graph().vlevel[d.0 as usize];
    let (a, x) = (t.vertex("g2/A").unwrap(), t.vertex("g2/X").unwrap());
    remove_buf(&mut db, "g2");
    t.sync(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 1), "{s:?}");
    let g = t.graph();
    assert_eq!(g.vlevel[d.0 as usize], before - 2);
    assert!(!g.is_live(a.0) && !g.is_live(x.0));
    assert!(t.vertex("g2/A").is_none());
    assert_fresh(&mut t, &db);
    insert_buffer(&mut db, "b1", &[("f1", "D")]);
    t.sync(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 2), "{s:?}");
    assert_eq!(t.vertex("b1/A"), Some(a));
    assert_eq!(t.vertex("b1/X"), Some(x));
    assert_fresh(&mut t, &db);
}

/// A buffer on the clock net changes the clock network: the timer builds again.
#[test]
fn buffer_on_a_clock_net_rebuilds() {
    let (mut db, _) = chain();
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "cb", &[("f1", "CLK")]);
    t.sync(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.rebuilds_clock_network), (1, 1), "{s:?}");
    assert!(t.clock_net().is_member(t.vertex("cb/X").unwrap()));
    assert_fresh(&mut t, &db);
}

/// A new pin that a `-through` list matches changes the points of the exception: the timer
/// builds again.
#[test]
fn a_new_pin_in_a_through_list_rebuilds() {
    let (mut db, _) = chain();
    let mut x = db.begin();
    let sdc = "set_units -time ps -capacitance fF\n\
               set_false_path -through [get_pins */X]\n";
    x.add_constraints("x.sdc", common::sdc(sdc, "x.sdc"))
        .unwrap();
    let _ = x.commit("exception");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.rebuilds_resolution), (1, 1), "{s:?}");
    assert_fresh(&mut t, &db);
}

/// Exception states get their IDs by the level they first appear at. Two buffers in front of
/// `g3/A` move the state of the false path through it past the level of the state of the one
/// through `g2/X`, so a full update numbers them the other way round: the incremental update
/// sees it and runs a full update of the values.
#[test]
fn tag_ids_follow_the_levels_a_topology_edit_moves() {
    let (mut db, _) = chain();
    let mut x = db.begin();
    let sdc = "set_units -time ps -capacitance fF\n\
               set_false_path -through [get_pins g2/X]\n\
               set_false_path -through [get_pins g3/A]\n";
    x.add_constraints("x.sdc", common::sdc(sdc, "x.sdc"))
        .unwrap();
    let _ = x.commit("exceptions");
    let mut t = timer(&db, &knobs(0.125, 1.0));
    assert!(t.tags().unwrap().states().len() >= 3);
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    t.sync(&db, &Job::new(None)).unwrap();
    insert_buffer(&mut db, "b2", &[("g3", "A")]);
    t.sync(&db, &Job::new(None)).unwrap();
    let s = t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 2), "{s:?}");
    assert!(s.tag_changes >= 1, "{s:?}");
    assert_fresh(&mut t, &db);
}
