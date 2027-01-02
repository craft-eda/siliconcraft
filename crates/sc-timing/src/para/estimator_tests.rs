#![allow(
    clippy::many_single_char_names,
    reason = "i instances, n nets, o an overlay, e an estimator, c a context"
)]

use std::sync::Arc;

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{InstId, NetId};
use craft_db::{Db, MasterRef, PlacementOverlay, PlacementView};
use craft_kernel::Job;
use sc_steiner::{Lut, SteinerKnobs};

use super::*;
use crate::para::{RcReject, Strips, net_tree, stored_or, wire_of_rc};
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
        .map(|n| {
            t.add_inst(craft_db::ROOT_SCOPE, n, top, MasterRef::Module(leaf))
                .unwrap()
        })
        .collect();
    let n0 = t.add_net(craft_db::ROOT_SCOPE, "n0", top).unwrap();
    let n1 = t.add_net(craft_db::ROOT_SCOPE, "n1", top).unwrap();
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
        via: crate::wire::unit_rc::NO_VIA,
        sink_c: 0.0,
    };
    WireCtx {
        unit: u,
        clock_unit: Ok(u),
        clock_note: None,
        dbu_per_um: 1000.0,
        knobs: SteinerKnobs::new(0, 0.3),
        c_table: None,
        detour: None,
        notes: Vec::new(),
        density: None,
        table: None,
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
                port: false,
            })
            .collect(),
        sink_caps: [vec![cap], vec![cap]],
        clock_unit: false,
        buffered_ok: false,
        drive: 0,
        stored: None,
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
    t.place(i[0], pt(1, 1), Orient::N, craft_db::PlaceStatus::Placed)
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
    let m = MasterRef::Module(craft_core::id::ModuleId::new(0));
    assert_eq!(e.swap_master(i[0], Some(m)), None);
    let o = overlay(1);
    assert_eq!(
        e.placed(&o)
            .master(i[0], MasterRef::Module(craft_core::id::ModuleId::new(1))),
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
    let stale = craft_db::DesignPlacement::of(db.id(), &old);
    let err = e.sync(&db, &stale, &Job::new(None)).unwrap_err();
    assert_eq!(err.code().as_str(), "TIM0001", "{}", err.message);
    assert!(err.message.contains("is of epoch"), "{}", err.message);
    let snap = db.snapshot();
    e.sync(
        &db,
        &craft_db::DesignPlacement::of(db.id(), &snap),
        &Job::new(None),
    )
    .unwrap();
}

/// A net of a driver at `(0, 0)` and `n` sinks of 1 fF at `at(k)` (DBU).
fn wide_spec(n: u32, at: impl Fn(u32) -> (i32, i32)) -> NetSpec {
    let pins = std::iter::once(NetPin {
        at: Some(pt(0, 0)),
        id: 0,
        name: "d".to_owned(),
        port: false,
    })
    .chain((0..n).map(|k| {
        let (x, y) = at(k);
        NetPin {
            at: Some(pt(x, y)),
            id: k + 1,
            name: format!("s{k}"),
            port: false,
        }
    }))
    .collect();
    NetSpec {
        name: "wide".to_owned(),
        pins,
        sink_caps: [vec![1.0; n as usize], vec![1.0; n as usize]],
        clock_unit: false,
        buffered_ok: false,
        drive: 0,
        stored: None,
    }
}

/// The strip bound by hand: a 100 by 50 um box and 8 sinks. Lines along x: k = 1 gives
/// 100 + 50 + 8 * 25 = 350 um, k = 2 the same (the smaller k stays); along y the best is
/// k = 3 at 150 + 100 + 8 * 100 / 6 = 383.3 um. So 350 um, 70 fF of wire at 0.2 fF/um, 78 fF
/// with the pins, a path of 100 + 50 + 25 um at 0.001 kOhm/um and an Elmore bound of
/// 0.175 * 78 = 13.65 ps at every sink.
#[test]
fn the_strip_bound_by_hand() {
    let s = Strips::best(100.0, 50.0, 8);
    assert_eq!((s.vertical, s.k), (false, 1));
    assert_eq!(s.length(), 350.0);
    let v = Strips::best(50.0, 100.0, 8);
    assert_eq!((v.vertical, v.k, v.length()), (true, 1, 350.0));
    let spec = wide_spec(8, |k| {
        let k = i32::try_from(k).unwrap();
        (
            100_000 - 10_000 * k,
            if k == 0 { 50_000 } else { 5_000 * k },
        )
    });
    let c = ctx();
    let lut = Lut::load().unwrap();
    let (w, fb) = bounded_wire(&c.env(lut), &spec).unwrap();
    assert_eq!(fb, vec![crate::wire::Fallback::Bound]);
    for rf in crate::Rf::ALL {
        assert!((w.pi[rf.idx()].total() - 78.0).abs() < 1e-9, "{:?}", w.pi);
        assert_eq!(w.pi[rf.idx()].r, 0.0);
        for &d in w.elmore(rf) {
            assert!((d - 13.65).abs() < 1e-9, "{d}");
        }
    }
    // A box of one point (all sinks on the driver) has no wire.
    let flat = wide_spec(5, |_| (0, 0));
    let (w, _) = bounded_wire(&c.env(lut), &flat).unwrap();
    assert_eq!(w.pi[0].total(), 5.0);
    assert_eq!(w.elmore(crate::Rf::Rise), &[0.0; 5]);
}

/// The bound is above the tree of the estimator, in length, load and the largest Elmore delay,
/// for sinks at random places (fixed seed) of nets of 12 to 4000 sinks.
#[test]
fn the_strip_bound_is_above_the_tree() {
    let c = ctx();
    let lut = Lut::load().unwrap();
    let env = c.env(lut);
    let mut x: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        i32::try_from(x % 400_000).unwrap()
    };
    for n in [12_u32, 50, 300, 4000] {
        let at: Vec<(i32, i32)> = (0..n).map(|_| (next(), next() / 2)).collect();
        let spec = wide_spec(n, |k| at[k as usize]);
        let tree = net_tree(&env, &spec).unwrap();
        #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
        let tree_um = tree.length() as f64 / c.dbu_per_um;
        let (x0, x1) = (
            at.iter().map(|p| p.0).min().unwrap().min(0),
            at.iter().map(|p| p.0).max().unwrap().max(0),
        );
        let (y0, y1) = (
            at.iter().map(|p| p.1).min().unwrap().min(0),
            at.iter().map(|p| p.1).max().unwrap().max(0),
        );
        let strips = Strips::best(
            f64::from(x1 - x0) / c.dbu_per_um,
            f64::from(y1 - y0) / c.dbu_per_um,
            n as usize,
        );
        assert!(
            strips.length() >= tree_um,
            "{n}: {} < {tree_um}",
            strips.length()
        );
        let (b, _) = bounded_wire(&env, &spec).unwrap();
        let (t, _) = wire_of_spec(&env, &spec).unwrap();
        let max = |w: &NetWire| {
            w.elmore(crate::Rf::Rise)
                .iter()
                .copied()
                .fold(0.0, f64::max)
        };
        assert!(b.pi[0].total() >= t.pi[0].total(), "{n}");
        assert!(max(&b) >= max(&t), "{n}: {} < {}", max(&b), max(&t));
    }
}

/// An estimator with a terminal bound gives the strip bound from that many sinks on and the
/// tree below it, and an estimator made fresh from it does the same.
#[test]
fn a_bounded_estimator_bounds_from_the_threshold_on() {
    let c = ctx();
    let lut = Lut::load().unwrap();
    let at = |k: u32| {
        let k = i32::try_from(k).unwrap();
        (7_000 * k, 3_000 * (k % 4))
    };
    let (small, big) = (wide_spec(7, at), wide_spec(8, at));
    let ask = |e: &mut Estimator, s: &NetSpec| {
        e.request(&c, lut, &[0], |_| Some((NetId::new(0), s.clone())))
            .unwrap()
            .pop()
            .flatten()
            .unwrap()
    };
    let mut e = Estimator::bounded(8);
    assert_eq!(e.bound(), Some(8));
    let (w, fb) = ask(&mut e, &small);
    let (tree, _) = wire_of_spec(&c.env(lut), &small).unwrap();
    assert_eq!(*w, tree);
    assert_eq!(fb, Vec::new());
    for mut e in [Estimator::bounded(8), e.fresh()] {
        let (w, fb) = ask(&mut e, &big);
        assert_eq!(fb, vec![crate::wire::Fallback::Bound]);
        assert_eq!(*w, bounded_wire(&c.env(lut), &big).unwrap().0);
    }
    let (w, fb) = ask(&mut Estimator::new(), &big);
    assert_eq!(fb, Vec::new());
    assert_eq!(*w, wire_of_spec(&c.env(lut), &big).unwrap().0);
    assert_eq!(Estimator::new().fresh().bound(), None);
}

/// A unit RC that differs by direction prices every part of the strip tree at the larger
/// resistance and capacitance per um, in both orientations of the box: 350 um at 0.2 fF/um and
/// 8 pins of 1 fF give 78 fF; the path of 175 um at 0.004 kOhm/um gives 0.7 * 78 = 54.6 ps.
#[test]
fn the_strip_bound_takes_the_larger_unit_rc() {
    let u = UnitRc {
        h: (0.001, 0.2),
        v: (0.004, 0.1),
        via: crate::wire::unit_rc::NO_VIA,
        sink_c: 0.0,
    };
    let c = WireCtx {
        unit: u,
        clock_unit: Ok(u),
        ..ctx()
    };
    let lut = Lut::load().unwrap();
    for swap in [false, true] {
        let spec = wide_spec(8, |k| {
            let k = i32::try_from(k).unwrap();
            let (x, y) = (
                100_000 - 10_000 * k,
                if k == 0 { 50_000 } else { 5_000 * k },
            );
            if swap { (y, x) } else { (x, y) }
        });
        let (w, _) = bounded_wire(&c.env(lut), &spec).unwrap();
        for rf in crate::Rf::ALL {
            assert!(
                (w.pi[rf.idx()].total() - 78.0).abs() < 1e-9,
                "{swap}: {:?}",
                w.pi
            );
            for &d in w.elmore(rf) {
                assert!((d - 54.6).abs() < 1e-9, "{swap}: {d}");
            }
        }
    }
}

/// A stored network of three nodes in a line, for the net of `spec`: the driver (pin 0), a node
/// inside the wire and the sink (pin 1). 0.1 kOhm and 0.2 kOhm, 1, 2 and 3 fF to ground.
fn line_rc() -> craft_db::RcNet {
    use craft_core::id::PinId;
    use craft_db::RcNode;
    let node = |pin: Option<u32>, x: i32| RcNode {
        pin: pin.map(PinId::new),
        at: pt(x, 0),
        layer: None,
    };
    craft_db::RcNet {
        nodes: vec![node(Some(0), 0), node(None, 50_000), node(Some(1), 100_000)],
        res: vec![(0, 1, 0.1), (1, 2, 0.2)],
        gnd: vec![1.0, 2.0, 3.0],
        couple: Vec::new(),
    }
}

fn with_rc(rc: craft_db::RcNet) -> NetSpec {
    NetSpec {
        stored: Some(Arc::new(rc)),
        ..spec([(0, 0), (100_000, 0)], 4.0)
    }
}

/// Two segments: node caps 1, 2 and 3 + 4 (the sink); Elmore of the middle node 0.1 * (2 + 7) =
/// 0.9 ps, of the sink 0.9 + 0.2 * 7 = 2.3 ps; the total capacitance is 10 fF.
#[test]
fn stored_network_gives_its_elmore_delay() {
    let s = with_rc(line_rc());
    let (w, fb) = wire_of_rc(&s, s.stored.as_ref().unwrap()).unwrap();
    assert_eq!(fb, Vec::<Fallback>::new());
    assert_eq!(w.rc, RcState::Stored);
    for rf in crate::Rf::ALL {
        assert!((w.elmore(rf)[0] - 2.3).abs() < 1e-12, "{}", w.elmore(rf)[0]);
        assert!((w.pi[rf.idx()].total() - 10.0).abs() < 1e-12);
    }
    // Through the estimator: the stored network wins over the tree, which gives another delay.
    let c = ctx();
    let lut = Lut::load().unwrap();
    let key = NetId::new(0);
    let mut e = Estimator::new();
    let m = e
        .request(&c, lut, &[0], |_| Some((key, s.clone())))
        .unwrap();
    assert_eq!(
        m[0].as_ref().unwrap().0.elmore(crate::Rf::Rise)[0].to_bits(),
        w.elmore(crate::Rf::Rise)[0].to_bits()
    );
    let tree = wire_of_spec(&c.env(lut), &NetSpec { stored: None, ..s })
        .unwrap()
        .0;
    assert!((tree.elmore(crate::Rf::Rise)[0] - 2.3).abs() > 1e-3);
}

/// Review focus 3: a split network or a pin without a node is never read as a tree; the
/// net has the estimate, the state `Unusable`, and a note that names the net.
#[test]
fn net_with_a_loop_falls_back_with_a_note() {
    use crate::codes::STORED_RC_UNUSABLE;
    let c = ctx();
    let lut = Lut::load().unwrap();
    let mut split = line_rc();
    split.res.pop();
    let mut lost = line_rc();
    lost.nodes[2].pin = None;
    lost.nodes[2].at = pt(7, 7);
    let mut neg = line_rc();
    neg.res[0].2 = -1.0;
    let cases = [
        (split, RcReject::Disconnected),
        (lost, RcReject::NoPin("p1".to_owned())),
        (neg, RcReject::Malformed),
    ];
    let est = wire_of_spec(&c.env(lut), &spec([(0, 0), (100_000, 0)], 4.0))
        .unwrap()
        .0;
    for (rc, why) in cases {
        let s = with_rc(rc);
        assert_eq!(wire_of_rc(&s, s.stored.as_ref().unwrap()).unwrap_err(), why);
        let (w, fb) = stored_or(&s, || wire_of_spec(&c.env(lut), &s)).unwrap();
        assert_eq!(fb, vec![Fallback::StoredRc], "{why:?}");
        assert_eq!(w.rc, RcState::Unusable);
        assert!(w.same_bits(&est), "{why:?}: the estimate");
        let mut log = crate::wire::FallbackLog::default();
        log.record(fb[0], &s.name);
        let notes = log.notes();
        assert_eq!(notes.len(), 1);
        assert_eq!(*notes[0].code(), STORED_RC_UNUSABLE);
        assert!(
            notes[0].message.contains("first: n"),
            "{}",
            notes[0].message
        );
    }
}

/// A stored network with a loop is used, not replaced by the estimate: a resistor of 0.3 kOhm
/// from the sink back to the driver is in parallel with the line, so the sink sees 1 / (1/0.3 +
/// 1/0.3) = 0.15 kOhm to the driver behind the node 1. The Elmore delay is the exact one, not
/// that of the tree without the resistor (2.3 ps). Both edges and the pi model are from the
/// network; a split network keeps its note.
#[test]
fn a_stored_network_with_a_loop_is_timed_with_its_loop() {
    let mut looped = line_rc();
    looped.res.push((2, 0, 0.3));
    let s = with_rc(looped);
    let (w, fb) = wire_of_rc(&s, s.stored.as_ref().unwrap()).unwrap();
    assert_eq!(fb, vec![Fallback::StoredLoop]);
    assert_eq!(w.rc, RcState::Stored);
    // Nodes 1 and 2 with 2 and 7 fF; conductances 10 (0-1), 5 (1-2), 3.333 (2-0).
    let (g1, g2, g3) = (10.0, 5.0, 1.0 / 0.3);
    let det = (g1 + g2) * (g2 + g3) - g2 * g2;
    let v2 = ((g1 + g2) * 7.0 + g2 * 2.0) / det;
    for rf in crate::Rf::ALL {
        assert!(
            (w.elmore(rf)[0] - v2).abs() < 1e-9,
            "{} {v2}",
            w.elmore(rf)[0]
        );
        assert!(v2 < 2.3 - 0.1);
        assert!((w.pi[rf.idx()].total() - 10.0).abs() < 1e-12);
    }
    // Through `stored_or`: no note, and the incremental store gives the same bits.
    let c = ctx();
    let lut = Lut::load().unwrap();
    let (again, fb) = stored_or(&s, || wire_of_spec(&c.env(lut), &s)).unwrap();
    assert_eq!(fb, vec![Fallback::StoredLoop]);
    assert!(again.same_bits(&w));
}

/// A net without a stored network has the wire it always had, bit for bit, and the origin
/// `Estimated`; a network that is not usable is `Unusable`; a changed network is another spec.
#[test]
fn no_parasitics_equals_main() {
    let c = ctx();
    let lut = Lut::load().unwrap();
    let key = NetId::new(0);
    let plain = spec([(0, 0), (100_000, 0)], 4.0);
    let mut e = Estimator::new();
    let m = e
        .request(&c, lut, &[0], |_| Some((key, plain.clone())))
        .unwrap();
    let direct = wire_of_spec(&c.env(lut), &plain).unwrap().0;
    let got = &m[0].as_ref().unwrap().0;
    assert!(got.same_bits(&direct));
    assert_eq!(got.rc, RcState::Estimated);
    let stored = with_rc(line_rc());
    // A changed network is another spec: its content is in the fingerprint.
    let mut other = line_rc();
    other.gnd[1] = 9.0;
    assert_ne!(fingerprint(&stored), fingerprint(&with_rc(other)));
    assert_ne!(fingerprint(&stored), fingerprint(&plain));
}

/// An instance pin is found by its pin ID only; a port by the only node without a pin at its
/// location. A pin of a cell never matches a node by location, a port whose node is elsewhere
/// has none, and a place with two nodes without a pin (two layers) does not say which is the port.
#[test]
fn a_port_is_found_by_its_location_and_nothing_else_is() {
    use craft_core::id::LayerId;
    let port_net = |rc: craft_db::RcNet, port: bool| {
        let mut s = with_rc(rc);
        s.pins[1].port = port;
        s
    };
    // The port at the place of the node, and the node of its pin has no pin.
    let mut at = line_rc();
    at.nodes[2].pin = None;
    let s = port_net(at.clone(), true);
    let (w, _) = wire_of_rc(&s, s.stored.as_ref().unwrap()).unwrap();
    assert!((w.elmore(crate::Rf::Rise)[0] - 2.3).abs() < 1e-12);
    // The same node and pin of a cell: a location is not a pin.
    let s = port_net(at.clone(), false);
    assert_eq!(
        wire_of_rc(&s, s.stored.as_ref().unwrap()).unwrap_err(),
        RcReject::NoPin("p1".to_owned())
    );
    // The node of the port is elsewhere.
    let mut away = at.clone();
    away.nodes[2].at = pt(7, 7);
    let s = port_net(away, true);
    assert_eq!(
        wire_of_rc(&s, s.stored.as_ref().unwrap()).unwrap_err(),
        RcReject::NoPin("p1".to_owned())
    );
    // Two nodes without a pin at its place, on different layers.
    let mut two = at;
    two.nodes[2].layer = Some(LayerId::new(1));
    two.nodes.push(craft_db::RcNode {
        pin: None,
        at: pt(100_000, 0),
        layer: Some(LayerId::new(2)),
    });
    two.res.push((2, 3, 0.1));
    two.gnd.push(0.5);
    let s = port_net(two, true);
    assert_eq!(
        wire_of_rc(&s, s.stored.as_ref().unwrap()).unwrap_err(),
        RcReject::NoPin("p1".to_owned())
    );
}
