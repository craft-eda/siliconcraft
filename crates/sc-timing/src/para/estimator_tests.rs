#![allow(
    clippy::many_single_char_names,
    reason = "i instances, n nets, o an overlay, e an estimator, c a context"
)]

use std::sync::Arc;

use sc_core::geom::{Orient, Point, Rect};
use sc_core::id::{InstId, NetId};
use sc_db::{Db, MasterRef, PlacementOverlay, PlacementView};
use sc_kernel::Job;
use sc_steiner::{Lut, SteinerKnobs};

use super::*;
use crate::wire::NetPin;
use crate::wire::unit_rc::UnitRc;

fn pt(x: i32, y: i32) -> Point {
    Point { x, y }
}

/// A design with instances `a`, `b`, `c` and nets `n0` (a, b) and `n1` (b, c).
fn design() -> (Db, [InstId; 3], [NetId; 2]) {
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let leaf = t.add_module("leaf");
    let i: Vec<InstId> = ["a", "b", "c"]
        .iter()
        .map(|n| t.add_inst(n, top, MasterRef::Module(leaf)).unwrap())
        .collect();
    let n0 = t.add_net("n0", top).unwrap();
    let n1 = t.add_net("n1", top).unwrap();
    for (inst, pin, net) in [
        (i[0], "y", n0),
        (i[1], "a", n0),
        (i[1], "y", n1),
        (i[2], "a", n1),
    ] {
        let p = t.add_pin(inst, pin).unwrap();
        t.connect(p, Some(net)).unwrap();
    }
    let _ = t.commit("setup");
    (db, [i[0], i[1], i[2]], [n0, n1])
}

fn overlay(slots: usize) -> PlacementOverlay {
    let r = Rect {
        lo: pt(0, 0),
        hi: pt(100, 100),
    };
    PlacementOverlay::new(r, r, Vec::new(), Vec::new(), slots, 0)
}

fn ctx() -> WireCtx {
    let u = UnitRc {
        h: (0.001, 0.2),
        v: (0.001, 0.2),
    };
    WireCtx {
        unit: u,
        clock_unit: Ok(u),
        dbu_per_um: 1000.0,
        knobs: SteinerKnobs::new(0, 0.3),
    }
}

fn spec(at: [(i32, i32); 2], cap: f64) -> NetSpec {
    NetSpec {
        name: "n".to_owned(),
        pins: at
            .iter()
            .enumerate()
            .map(|(k, &(x, y))| NetPin {
                at: Some(pt(x, y)),
                id: u32::try_from(k).unwrap(),
                name: format!("p{k}"),
            })
            .collect(),
        sink_caps: [vec![cap], vec![cap]],
        clock_unit: false,
    }
}

#[test]
fn a_first_sync_is_a_rebuild_all_and_a_second_marks_nothing() {
    let (db, _, _) = design();
    let o = overlay(3);
    let mut e = Estimator::new();
    let job = Job::new(None);
    e.sync(&db, &o, &job).unwrap();
    assert_eq!((e.stats().all_marked, e.stats().rebuilds), (1, 0));
    let v = e.version();
    assert_eq!(e.dirty_since(0), None, "before every net was marked");
    assert_eq!(e.dirty_since(v), Some(Vec::new()));
    e.sync(&db, &o, &job).unwrap();
    assert_eq!(e.version(), v);
    assert_eq!(e.dirty_since(v + 1), None, "a version not reached");
}

#[test]
fn a_move_marks_the_nets_of_the_pins_of_the_instance() {
    let (db, i, n) = design();
    let mut o = overlay(3);
    let mut e = Estimator::new();
    let job = Job::new(None);
    e.sync(&db, &o, &job).unwrap();
    let v = e.version();
    o.place(i[2], pt(5, 5), Orient::N);
    e.sync(&db, &o, &job).unwrap();
    assert_eq!(e.dirty_since(v), Some(vec![n[1]]));
    o.place(i[1], pt(6, 6), Orient::N);
    e.sync(&db, &o, &job).unwrap();
    assert_eq!(e.dirty_since(v), Some(vec![n[0], n[1]]));
    assert_eq!(e.stats().moves_read, 2);
}

#[test]
fn a_database_change_marks_its_nets() {
    let (mut db, i, n) = design();
    let o = overlay(3);
    let mut e = Estimator::new();
    let job = Job::new(None);
    e.sync(&db, &o, &job).unwrap();
    let v = e.version();
    let mut t = db.begin();
    let c_a = t.design().pins_of(i[2])[0];
    t.connect(c_a, Some(n[0])).unwrap();
    let _ = t.commit("reconnect");
    e.sync(&db, &o, &job).unwrap();
    assert_eq!(e.dirty_since(v), Some(vec![n[0], n[1]]));
    // A move of an instance whose footprint the database cannot bound marks every net.
    let v = e.version();
    let mut t = db.begin();
    t.place(i[0], pt(1, 1), Orient::N, sc_db::PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("move");
    e.sync(&db, &o, &job).unwrap();
    assert_eq!(e.dirty_since(v), None);
    assert_eq!(e.stats().all_marked, 2);
}

#[test]
fn another_placement_with_a_higher_version_is_a_rebuild_all() {
    let (db, i, _) = design();
    let o = overlay(3);
    let mut other = overlay(3);
    other.place(i[0], pt(9, 9), Orient::N);
    other.place(i[0], pt(9, 9), Orient::N);
    let mut e = Estimator::new();
    let job = Job::new(None);
    e.sync(&db, &o, &job).unwrap();
    let v = e.version();
    e.sync(&db, &other, &job).unwrap();
    assert_eq!(e.stats().all_marked, 2);
    assert_eq!(e.dirty_since(v), None);
}

#[test]
fn a_failed_sync_clears_the_cursors_and_drops_every_entry() {
    let (db, i, n) = design();
    let mut o = overlay(3);
    let mut e = Estimator::new();
    let lut = Lut::load().unwrap();
    e.sync(&db, &o, &Job::new(None)).unwrap();
    e.request(&ctx(), lut, &[0], |_| {
        Some((n[0], spec([(0, 0), (10, 0)], 1.0)))
    })
    .unwrap();
    assert!(e.entry(n[0]).is_some());
    o.place(i[0], pt(1, 1), Orient::N);
    let spent = Job::new(Some(0));
    assert!(e.sync(&db, &o, &spent).is_err());
    assert_eq!(e.cursors(), (None, None));
    assert!(e.entry(n[0]).is_none());
    assert_eq!(e.dirty_since(0), None);
}

#[test]
fn an_entry_is_shared_for_an_equal_spec_and_built_again_for_another() {
    let (_, _, n) = design();
    let mut e = Estimator::new();
    let lut = Lut::load().unwrap();
    let c = ctx();
    let s0 = spec([(0, 0), (10, 0)], 1.0);
    let first = e
        .request(&c, lut, &[0], |_| Some((n[0], s0.clone())))
        .unwrap();
    let again = e
        .request(&c, lut, &[0], |_| Some((n[0], s0.clone())))
        .unwrap();
    let (a, b) = (first[0].as_ref().unwrap(), again[0].as_ref().unwrap());
    assert!(Arc::ptr_eq(&a.0, &b.0), "the same spec shares the entry");
    assert_eq!(e.stats().nets_rebuilt, 1);
    assert_eq!(e.stats().nets_reused, 1);
    for other in [spec([(0, 0), (20, 0)], 1.0), spec([(0, 0), (10, 0)], 2.0)] {
        let r = e
            .request(&c, lut, &[0], |_| Some((n[0], other.clone())))
            .unwrap();
        let w = &r[0].as_ref().unwrap().0;
        assert!(!Arc::ptr_eq(w, &a.0), "another spec builds the entry again");
        assert_eq!(e.entry(n[0]).unwrap().1, fingerprint(&other));
    }
    // Another context drops the entries.
    let mut c2 = c.clone();
    c2.dbu_per_um = 2000.0;
    e.request(&c2, lut, &[0], |_| Some((n[0], s0.clone())))
        .unwrap();
    assert_eq!(e.stats().nets_rebuilt, 4);
}

#[test]
fn a_scratch_request_changes_nothing() {
    let (_, _, n) = design();
    let mut e = Estimator::new();
    let lut = Lut::load().unwrap();
    let c = ctx();
    e.request(&c, lut, &[0], |_| {
        Some((n[0], spec([(0, 0), (10, 0)], 1.0)))
    })
    .unwrap();
    let before = e.entry(n[0]).map(|x| x.1);
    e.scratch(&c, lut, &[0], |_| {
        Some((n[0], spec([(0, 0), (30, 0)], 1.0)))
    })
    .unwrap();
    assert_eq!(e.entry(n[0]).map(|x| x.1), before);
}

#[test]
fn the_fingerprint_ignores_the_name_and_sees_every_input() {
    let s = spec([(0, 0), (10, 0)], 1.0);
    let mut renamed = s.clone();
    renamed.name = "other".to_owned();
    renamed.pins[1].name = "q".to_owned();
    assert_eq!(fingerprint(&s), fingerprint(&renamed));
    let mut v = vec![];
    let mut x = s.clone();
    x.pins[1].at = None;
    v.push(x);
    let mut x = s.clone();
    x.pins[1].id = 7;
    v.push(x);
    let mut x = s.clone();
    x.sink_caps[1][0] = -0.0 + 1.5;
    v.push(x);
    let mut x = s.clone();
    x.clock_unit = true;
    v.push(x);
    for x in v {
        assert_ne!(fingerprint(&s), fingerprint(&x), "{x:?}");
    }
}

#[test]
fn scratch_masters_swap_and_restore() {
    let (_, i, _) = design();
    let mut e = Estimator::new();
    let m = MasterRef::Module(sc_core::id::ModuleId::new(0));
    assert_eq!(e.swap_master(i[0], Some(m)), None);
    let o = overlay(1);
    assert_eq!(
        e.placed(&o)
            .master(i[0], MasterRef::Module(sc_core::id::ModuleId::new(1))),
        m
    );
    assert_eq!(e.swap_master(i[0], None), Some(m));
    assert!(e.placed(&o).masters.is_empty());
    let _ = o.version();
}

#[test]
fn a_committed_placement_of_an_older_snapshot_is_refused() {
    let (mut db, i, _) = design();
    let old = db.snapshot();
    let mut t = db.begin();
    let c_a = t.design().pins_of(i[2])[0];
    t.connect(c_a, None).unwrap();
    let _ = t.commit("disconnect");
    let mut e = Estimator::new();
    let stale = sc_db::DesignPlacement::of(db.id(), &old);
    let err = e.sync(&db, &stale, &Job::new(None)).unwrap_err();
    assert_eq!(err.code().as_str(), "TIM0001", "{}", err.message);
    assert!(err.message.contains("is of epoch"), "{}", err.message);
    let snap = db.snapshot();
    e.sync(
        &db,
        &sc_db::DesignPlacement::of(db.id(), &snap),
        &Job::new(None),
    )
    .unwrap();
}
