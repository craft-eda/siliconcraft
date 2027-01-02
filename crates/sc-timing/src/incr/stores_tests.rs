//! The three stores (database, placement, parasitics estimator) with their cursors, on the small
//! sky130 design of `incr::tests` on a trial placement with Steiner wires (needs
//! `SC_SKY130_HD`). Every sync runs with `timing.check_full`, and each test also compares the
//! timer with a fresh estimator and a fresh timer at the same placement.

#![allow(
    clippy::many_single_char_names,
    reason = "t is a timer, f a fresh one, o an overlay, p an estimator"
)]

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{InstId, PortId};
use craft_db::{Db, OverlayPin, PlacementOverlay, PlacementView};
use craft_kernel::Job;

use crate::drc::DrcNets;
use crate::incr::edit::tests::{insert_buffer, inst};
use crate::incr::tests::chain;
use crate::para::Estimator;
use crate::{El, Scenario, Timer, TimingKnobs, WireKnobs};

/// Steiner wires, `timing.check_full` on, the spare fraction and overflow bound given.
pub(super) fn knobs(spare: f64, rebuild: f64) -> TimingKnobs {
    TimingKnobs {
        wire: "steiner".to_owned(),
        check_full: true,
        level_spare: spare,
        overflow_rebuild: rebuild,
        ..crate::timer::tests::knobs()
    }
}

/// An explicit unit RC, so the test does not read the layers of the library.
fn wire() -> WireKnobs {
    WireKnobs {
        signal_r_kohm_per_um: 0.01,
        signal_c_ff_per_um: 0.2,
        ..WireKnobs::default()
    }
}

/// The trial placement of the chain: each instance at its own place, an I/O pin per port.
pub(super) fn overlay(db: &Db) -> PlacementOverlay {
    overlay_at(db, |k| Point {
        x: 10_000 + 15_000 * k,
        y: 2_720 * (k % 3),
    })
}

/// An I/O pin per port, and instance `k` placed at `at(k)`, in order (version: the number of
/// instances).
fn overlay_at(db: &Db, at: impl Fn(i32) -> Point) -> PlacementOverlay {
    let snap = db.snapshot();
    let d = &snap.design;
    let r = Rect {
        lo: Point { x: 0, y: 0 },
        hi: Point {
            x: 200_000,
            y: 200_000,
        },
    };
    let io = (0..d.ports.len())
        .map(|p| OverlayPin {
            port: PortId::new(p),
            at: Point {
                x: 0,
                y: 20_000 * i32::try_from(p).unwrap(),
            },
            orient: Orient::N,
            shape: Rect {
                lo: Point { x: -100, y: -100 },
                hi: Point { x: 100, y: 100 },
            },
            layer: None,
        })
        .collect();
    let mut o = PlacementOverlay::new(r, r, Vec::new(), io, d.insts.len() as usize, d.generation);
    for i in 0..d.insts.len() {
        let k = i32::try_from(i).unwrap();
        o.place(InstId::new(i), at(k), Orient::N);
    }
    o
}

/// The chain, its overlay, an estimator and a timer of all three, up to date.
pub(super) fn stores(spare: f64, rebuild: f64) -> (Db, PlacementOverlay, Estimator, Timer) {
    stores_with(&knobs(spare, rebuild))
}

/// As [`stores`] with the knobs `k`.
pub(super) fn stores_with(k: &TimingKnobs) -> (Db, PlacementOverlay, Estimator, Timer) {
    let (db, _) = chain();
    let o = overlay(&db);
    let mut p = Estimator::new();
    let job = Job::new(None);
    let (mut t, _) =
        Timer::from_db(&db, &o, &mut p, k, &wire(), &job).unwrap_or_else(|d| panic!("{d:?}"));
    t.update(&job).unwrap();
    (db, o, p, t)
}

/// A fresh timer of `db` at `o` with a fresh estimator and the fanout fallback `ff`.
pub(super) fn fresh(db: &Db, o: &dyn PlacementView, ff: Option<f64>) -> Timer {
    let snap = db.snapshot();
    let k = TimingKnobs {
        check_full: false,
        ..knobs(0.125, 1.0)
    };
    let (mut f, _) = Timer::new_placed(
        &snap,
        o,
        &mut Estimator::new(),
        &k,
        &wire(),
        None,
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    f.set_fanout_fallback(ff);
    f.update_full(&Job::new(None)).unwrap();
    f
}

/// What a test compares: the slack of every endpoint by edge, the worst and total slack of
/// both checks, as bits, and the design-rule report.
fn readout(t: &mut Timer) -> (Vec<u64>, String) {
    let mut out = Vec::new();
    let eps: Vec<_> = t.endpoints().iter().map(|e| e.vertex).collect();
    for v in eps {
        for el in El::ALL {
            let s = t.slack(v, Scenario(0), el).unwrap();
            out.extend(s.into_iter().flatten().map(f64::to_bits));
        }
    }
    for el in El::ALL {
        let (w, tns) = t.wns_tns(Scenario(0), el).unwrap();
        out.extend([w.map_or(u64::MAX, f64::to_bits), tns.to_bits()]);
    }
    // The design rules by name: a renumbered graph has other vertex and net IDs.
    let rep = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    let mut drc: Vec<String> = rep
        .records
        .iter()
        .map(|r| {
            format!(
                "{} {} {:?} {:?} {} {} {:?}",
                t.net_name(r.net),
                t.name(r.vertex),
                r.class,
                r.edge,
                r.value.to_bits(),
                r.limit.to_bits(),
                r.source
            )
        })
        .collect();
    drc.push(format!(
        "{:?} {} {} {} {} {} {}",
        rep.checked,
        rep.no_fanout_limit,
        rep.ideal_nets,
        rep.constant_nets,
        rep.clock_nets,
        rep.no_slew,
        rep.assumed_fanout_loads
    ));
    (out, drc.join("\n"))
}

/// `t` reads what a fresh timer at `o` reads.
fn assert_fresh(t: &mut Timer, db: &Db, o: &dyn PlacementView, ff: Option<f64>) {
    let mut f = fresh(db, o, ff);
    assert_eq!(readout(t), readout(&mut f));
}

pub(super) fn sync(t: &mut Timer, db: &Db, o: &dyn PlacementView, p: &mut Estimator) {
    t.sync(db, o, p, &Job::new(None))
        .unwrap_or_else(|d| panic!("{d:?}"));
}

/// A `place` with no commit is seen: the estimator reads the placement version and the timer
/// the estimator version, not only the epoch. Dropping either cursor leaves the old wires.
#[test]
fn a_place_without_a_commit_is_seen_by_the_next_sync() {
    let (db, mut o, mut p, mut t) = stores(0.125, 1.0);
    let before = readout(&mut t);
    let epoch = db.snapshot().epoch;
    o.place(
        inst(&db, "g2"),
        Point {
            x: 90_000,
            y: 30_000,
        },
        Orient::N,
    );
    sync(&mut t, &db, &o, &mut p);
    assert_eq!(db.snapshot().epoch, epoch, "nothing was committed");
    assert_eq!(p.stats().moves_read, 1);
    let after = readout(&mut t);
    assert_ne!(after, before, "the move changes the timing");
    assert_fresh(&mut t, &db, &o, None);
    // The nets of the moved instance only were built again.
    assert!(p.stats().nets_rebuilt < 10, "{:?}", p.stats());
}

/// An overflow renumbering, a forced rebuild and a failed sync each make the timer from its
/// whole configuration (the fanout fallback and the placement) and the caller's estimator.
#[test]
fn every_rebuild_path_keeps_the_configuration() {
    let ff = Some(1.0);
    // An overflow renumbering: no spare slot, so the buffer goes to the overflow list, and
    // `update_full` renumbers.
    let (mut db, mut o, mut p, mut t) = stores(0.0, 1.0);
    t.set_fanout_fallback(ff);
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    o.place(
        inst(&db, "b1"),
        Point {
            x: 50_000,
            y: 5_440,
        },
        Orient::N,
    );
    sync(&mut t, &db, &o, &mut p);
    assert!(t.graph().overflow_len() > 0, "the buffer is in overflow");
    let n = t.incr_stats().renumbers;
    t.update_full(&Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().renumbers, n + 1, "renumbered");
    assert_fresh(&mut t, &db, &o, ff);
    // A forced rebuild: new constraints.
    let mut x = db.begin();
    x.add_constraints(
        "more.sdc",
        "default",
        crate::incr::tests::common::sdc("set_load 12 [get_ports out1]\n", "more.sdc"),
    )
    .unwrap();
    let _ = x.commit("constraints");
    let n = t.incr_stats().rebuilds_constraints;
    sync(&mut t, &db, &o, &mut p);
    assert_eq!(t.incr_stats().rebuilds_constraints, n + 1);
    assert_fresh(&mut t, &db, &o, ff);
    // A failed sync, then a sync that builds again.
    o.place(
        inst(&db, "g1"),
        Point {
            x: 1_000,
            y: 60_000,
        },
        Orient::N,
    );
    insert_buffer(&mut db, "b2", &[("g2", "A")]);
    o.place(inst(&db, "b2"), Point { x: 70_000, y: 0 }, Orient::N);
    assert!(t.sync(&db, &o, &mut p, &Job::new(Some(0))).is_err());
    let n = t.incr_stats().rebuilds_no_log;
    sync(&mut t, &db, &o, &mut p);
    assert_eq!(t.incr_stats().rebuilds_no_log, n + 1);
    assert_fresh(&mut t, &db, &o, ff);
}

/// An undo of a committed buffer leaves its place in the overlay for a dead instance; the
/// sync reads no pin of it.
#[test]
fn a_buffer_inserted_placed_and_undone_syncs_to_a_fresh_timer() {
    let (mut db, mut o, mut p, mut t) = stores(0.125, 1.0);
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    o.place(
        inst(&db, "b1"),
        Point {
            x: 50_000,
            y: 5_440,
        },
        Orient::N,
    );
    sync(&mut t, &db, &o, &mut p);
    assert_fresh(&mut t, &db, &o, None);
    db.undo().unwrap();
    t.sync(&db, &o, &mut p, &Job::new(None))
        .unwrap_or_else(|d| panic!("no TIM0401 after an undo: {d:?}"));
    assert_fresh(&mut t, &db, &o, None);
}

/// The estimator synced on its own, then a timer sync that fails, then one that builds again.
#[test]
fn an_estimator_sync_then_a_failed_timer_sync_then_a_rebuild_is_fresh() {
    let (db, mut o, mut p, mut t) = stores(0.125, 1.0);
    o.place(
        inst(&db, "g3"),
        Point {
            x: 3_000,
            y: 90_000,
        },
        Orient::N,
    );
    p.sync(&db, &o, &Job::new(None)).unwrap();
    let v = p.version();
    // The timer gets a spent job: it fails after the estimator marked the nets, and the
    // estimator, synced already, is not touched.
    assert!(t.sync(&db, &o, &mut p, &Job::new(Some(0))).is_err());
    assert_eq!(p.version(), v);
    sync(&mut t, &db, &o, &mut p);
    assert_fresh(&mut t, &db, &o, None);
}

/// Another placement with a higher version is another view: every net is asked for again. A
/// cursor that compared versions only would read the moves of the other view's log since the
/// old version and keep the wires of every other net.
#[test]
fn another_placement_with_a_higher_version_syncs_to_a_fresh_timer() {
    let (db, o, mut p, mut t) = stores(0.125, 1.0);
    // Every instance elsewhere, at the version of `o`, then moves of `g1` alone so the other
    // view is ahead.
    let mut other = overlay_at(&db, |k| Point {
        x: 120_000 - 20_000 * k,
        y: 40_000,
    });
    assert_eq!(other.version(), o.version());
    let g1 = inst(&db, "g1");
    while other.version() <= o.version() + 2 {
        other.place(g1, Point { x: 5_000, y: 5_000 }, Orient::N);
    }
    assert!(other.version() > o.version());
    assert_eq!(other.moved_since(o.version()), Some(vec![g1]));
    sync(&mut t, &db, &other, &mut p);
    assert_fresh(&mut t, &db, &other, None);
}

/// A shared estimator entry that is not the model of its spec is `TIM0602` from
/// `timing.check_full`, which builds a fresh estimator and compares.
#[test]
fn check_full_compares_the_estimator_entries() {
    let (db, mut o, mut p, mut t) = stores(0.125, 1.0);
    p.corrupt_last_entry();
    o.place(inst(&db, "g1"), Point { x: 1_000, y: 1_000 }, Orient::N);
    let e = t.sync(&db, &o, &mut p, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0602", "{}", e.message);
    assert!(e.message.contains("estimator entry"), "{}", e.message);
}

/// The stores give the same bits at 1, 8 and 16 threads.
#[test]
fn the_stores_are_identical_at_any_thread_count() {
    let run = || {
        let (mut db, mut o, mut p, mut t) = stores(0.0, 1.0);
        let mut out = vec![readout(&mut t)];
        o.place(
            inst(&db, "g2"),
            Point {
                x: 90_000,
                y: 30_000,
            },
            Orient::N,
        );
        sync(&mut t, &db, &o, &mut p);
        out.push(readout(&mut t));
        insert_buffer(&mut db, "b1", &[("g3", "A")]);
        o.place(
            inst(&db, "b1"),
            Point {
                x: 50_000,
                y: 5_440,
            },
            Orient::N,
        );
        sync(&mut t, &db, &o, &mut p);
        t.update_full(&Job::new(None)).unwrap();
        out.push(readout(&mut t));
        (out, p.stats())
    };
    let one = craft_kernel::run_at(1, run).unwrap();
    for threads in [8, 16] {
        assert_eq!(
            craft_kernel::run_at(threads, run).unwrap(),
            one,
            "{threads} threads"
        );
    }
}

/// A move evaluated at a placement the timer was not synced to is `TIM0610`; after the sync it
/// is answered.
#[test]
fn evaluate_at_another_placement_is_tim0610() {
    let (db, mut o, mut p, mut t) = stores(0.125, 1.0);
    let cell = crate::incr::tests::common::sky130()
        .cell("sky130_fd_sc_hd__inv_2")
        .unwrap();
    let mv = crate::Move::Resize {
        inst: inst(&db, "g1"),
        to: cell,
    };
    o.place(
        inst(&db, "g2"),
        Point {
            x: 90_000,
            y: 30_000,
        },
        Orient::N,
    );
    let e = t
        .evaluate(
            &mv,
            crate::types::Scenario(0),
            u32::MAX,
            &o,
            &mut p,
            &Job::new(None),
        )
        .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0610", "{}", e.message);
    sync(&mut t, &db, &o, &mut p);
    t.evaluate(
        &mv,
        crate::types::Scenario(0),
        u32::MAX,
        &o,
        &mut p,
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
}

/// After a failed sync, `update_full` returns the error: a renumbering does not clear it.
#[test]
fn a_full_update_after_a_failed_sync_returns_its_error() {
    let (mut db, mut o, mut p, mut t) = stores(0.0, 1.0);
    insert_buffer(&mut db, "b1", &[("g3", "A")]);
    // The buffer has no place in the overlay: its nets have a pin without a location.
    let e = t.sync(&db, &o, &mut p, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0401", "{}", e.message);
    let again = t.update_full(&Job::new(None)).unwrap_err();
    assert_eq!(again.code().as_str(), "TIM0401");
    o.place(
        inst(&db, "b1"),
        Point {
            x: 50_000,
            y: 5_440,
        },
        Orient::N,
    );
    sync(&mut t, &db, &o, &mut p);
    assert_fresh(&mut t, &db, &o, None);
}

/// The resize of `g1` to `inv_2`.
fn resize_g1(db: &Db) -> crate::Move {
    crate::Move::Resize {
        inst: inst(db, "g1"),
        to: crate::incr::tests::common::sky130()
            .cell("sky130_fd_sc_hd__inv_2")
            .unwrap(),
    }
}

/// Without a wire model the timer reads no position: a sync that returns at once still
/// brings it to the placement, and a timer built by `new_placed` or `new_buffered` evaluates.
#[test]
fn a_timer_without_wires_evaluates_at_the_placement_it_was_given() {
    let (db, _) = chain();
    let mut o = overlay(&db);
    let mut p = Estimator::new();
    let job = Job::new(None);
    let k = TimingKnobs {
        wire: "none".to_owned(),
        ..knobs(0.125, 1.0)
    };
    let mv = resize_g1(&db);
    let (mut t, _) = Timer::from_db(&db, &o, &mut p, &k, &wire(), &job).unwrap();
    o.place(
        inst(&db, "g2"),
        Point {
            x: 90_000,
            y: 30_000,
        },
        Orient::N,
    );
    sync(&mut t, &db, &o, &mut p);
    t.evaluate(&mv, crate::types::Scenario(0), u32::MAX, &o, &mut p, &job)
        .unwrap_or_else(|d| panic!("from_db: {d:?}"));
    let snap = db.snapshot();
    let (mut f, _) =
        Timer::new_placed(&snap, &o, &mut Estimator::new(), &k, &wire(), None, &job).unwrap();
    f.evaluate(
        &mv,
        crate::types::Scenario(0),
        u32::MAX,
        &o,
        &mut Estimator::new(),
        &job,
    )
    .unwrap_or_else(|d| panic!("new_placed: {d:?}"));
    let (mut h, _) = Timer::new_buffered(&snap, &k, &wire(), None, &job).unwrap();
    h.evaluate(
        &mv,
        crate::types::Scenario(0),
        u32::MAX,
        &o,
        &mut Estimator::new(),
        &job,
    )
    .unwrap_or_else(|d| panic!("new_buffered: {d:?}"));
}

/// A move of an instance with no connected pin marks no net, so the sync returns at once; it
/// still brings the timer to the new version of the placement.
#[test]
fn a_move_that_marks_no_net_keeps_the_timer_at_the_placement() {
    let (mut db, _) = chain();
    let lone = {
        let inv = crate::incr::tests::common::sky130()
            .cell("sky130_fd_sc_hd__inv_1")
            .unwrap();
        let mut x = db.begin();
        let top = x.design().top.unwrap();
        let i = x
            .add_inst(
                craft_db::ROOT_SCOPE,
                "lone",
                top,
                craft_db::MasterRef::LibCell(inv),
            )
            .unwrap();
        let _ = x.commit("an instance with no pin");
        i
    };
    let mut o = overlay(&db);
    let mut p = Estimator::new();
    let job = Job::new(None);
    let (mut t, _) = Timer::from_db(&db, &o, &mut p, &knobs(0.125, 1.0), &wire(), &job)
        .unwrap_or_else(|d| panic!("{d:?}"));
    let v = p.version();
    o.place(lone, Point { x: 7_000, y: 7_000 }, Orient::N);
    sync(&mut t, &db, &o, &mut p);
    assert_eq!(p.version(), v, "the move marked no net");
    t.evaluate(
        &resize_g1(&db),
        crate::types::Scenario(0),
        u32::MAX,
        &o,
        &mut p,
        &job,
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
}

/// The comparison of estimator entries in `timing.check_full` is on bits: `-0.0` is not
/// `0.0`, and a NaN equals itself.
#[test]
fn estimator_entries_are_compared_by_bits() {
    use crate::para::{NetSpec, WireCtx};
    use crate::wire::NetPin;
    use crate::wire::unit_rc::UnitRc;
    let u = UnitRc {
        h: (0.001, 0.2),
        v: (0.001, 0.2),
        via: crate::wire::unit_rc::NO_VIA,
        sink_c: 0.0,
    };
    let ctx = WireCtx {
        unit: u,
        clock_unit: Ok(u),
        clock_note: None,
        dbu_per_um: 1000.0,
        knobs: sc_steiner::SteinerKnobs::new(0, 0.3),
        c_table: None,
        detour: None,
        notes: Vec::new(),
        density: None,
        table: None,
    };
    // Driver and sink at one point: no wire, an Elmore delay of exactly 0.
    let spec = NetSpec {
        name: "n".to_owned(),
        pins: (0..2)
            .map(|k| NetPin {
                at: Some(Point { x: 0, y: 0 }),
                id: k,
                name: format!("p{k}"),
                port: false,
            })
            .collect(),
        sink_caps: [vec![1.0], vec![1.0]],
        clock_unit: false,
        buffered_ok: false,
        drive: 0,
        stored: None,
    };
    let lut = sc_steiner::Lut::load().unwrap();
    let key = craft_core::id::NetId::new(3);
    let made = || {
        let mut e = Estimator::new();
        e.request(&ctx, lut, &[0], |_| Some((key, spec.clone())))
            .unwrap();
        e
    };
    let fresh = made();
    assert_eq!(
        fresh.entry(key).unwrap().0.elmore(crate::Rf::Rise)[0].to_bits(),
        0
    );
    let mut neg = made();
    neg.corrupt_last_entry_with(|w| w.elmore_mut()[0] = -0.0);
    assert!(
        super::para_difference(&neg, &fresh).is_some(),
        "-0.0 is not 0.0"
    );
    let (mut a, mut b) = (made(), made());
    a.corrupt_last_entry_with(|w| w.elmore_mut()[0] = f64::NAN);
    b.corrupt_last_entry_with(|w| w.elmore_mut()[0] = f64::NAN);
    assert_eq!(
        super::para_difference(&a, &b),
        None,
        "a NaN equals its bits"
    );
}

/// A constant net gets no Steiner tree: no estimator entry and no wire model, while the nets
/// around it keep theirs; the parasitics writer still gives it a tree, and the timer equals a
/// fresh one (`check_full` is on).
#[test]
fn a_constant_net_has_no_wire_model() {
    let (mut db, _) = chain();
    let snap = db.snapshot();
    let d = &snap.design;
    let by_name = |name: &str| {
        (0..d.nets.len())
            .map(craft_core::id::NetId::new)
            .find(|&n| d.net_name(n) == name)
            .unwrap()
    };
    let (n2, n3) = (by_name("n2"), by_name("n3"));
    let mut x = db.begin();
    x.set_net_constant(n2, Some(false)).unwrap();
    let _ = x.commit("tie");
    let o = overlay(&db);
    let mut p = Estimator::new();
    let job = Job::new(None);
    let (mut t, _) = Timer::from_db(&db, &o, &mut p, &knobs(0.125, 1.0), &wire(), &job)
        .unwrap_or_else(|d| panic!("{d:?}"));
    t.update(&job).unwrap();
    assert!(p.entry(n2).is_none(), "the constant net has an entry");
    assert!(p.entry(n3).is_some(), "the net after it keeps its entry");
    let n = t
        .graph()
        .nets
        .name_id
        .iter()
        .position(|&k| k == n2.raw())
        .unwrap();
    assert!(t.wire.as_ref().unwrap().nets[n].is_none());
    let written = t.net_parasitics(&o).unwrap().unwrap();
    assert!(
        written
            .nets
            .iter()
            .any(|w| w.net == u32::try_from(n).unwrap()),
        "the writer leaves the constant net out"
    );
    assert_fresh(&mut t, &db, &o, None);
}

/// The net `n2` of the chain (`g2/X` drives `f1/D`) with a stored network of three nodes in a
/// line: the pins at the ends and 1 fF to ground in the middle, 5 + 5 kOhm. Returns the net,
/// its network and the RC corner to set it in.
fn n2_network(db: &Db) -> (craft_core::id::NetId, craft_db::RcNet, String) {
    use craft_core::id::PinId;
    use craft_db::{RcNet, RcNode};
    let snap = db.snapshot();
    let d = &snap.design;
    let net = (0..d.nets.len())
        .map(craft_core::id::NetId::new)
        .find(|&n| &*d.net_name(n) == "n2")
        .unwrap();
    let pins: Vec<PinId> = d.net_pins().row(net.index()).to_vec();
    assert_eq!(pins.len(), 2, "g2/X drives f1/D");
    let node = |pin: Option<PinId>, x: i32| RcNode {
        pin,
        at: Point { x, y: 0 },
        layer: None,
    };
    let rc = RcNet {
        nodes: vec![
            node(Some(pins[0]), 0),
            node(None, 5),
            node(Some(pins[1]), 10),
        ],
        res: vec![(0, 1, 5.0), (1, 2, 5.0)],
        gnd: vec![0.0, 1.0, 0.0],
        couple: Vec::new(),
    };
    (net, rc, d.corners[0].rc.clone())
}

/// The timer times the stored network of a net before its estimate, and an edit that drops the
/// network gives the estimate back, bit for bit (needs `SC_SKY130_HD`). The timer equals a
/// fresh one after each step.
#[test]
fn a_stored_network_is_timed_and_its_drop_gives_the_estimate_back() {
    use crate::para::RcState;
    let (mut db, o, mut p, mut t) = stores(0.125, 1.0);
    let (net, rc, rc_corner) = n2_network(&db);
    let flat = t.graph_net(net).unwrap() as usize;
    let before = t.wire.as_ref().unwrap().nets[flat].clone().unwrap();
    assert_eq!(before.rc, RcState::Estimated);
    let mut tx = db.begin();
    tx.set_parasitics(&rc_corner, vec![(net, rc)]).unwrap();
    let _ = tx.commit("extract");
    sync(&mut t, &db, &o, &mut p);
    t.update(&Job::new(None)).unwrap();
    let stored = t.wire.as_ref().unwrap().nets[flat].clone().unwrap();
    assert_eq!(stored.rc, RcState::Stored);
    // The sink capacitance is the total minus the 1 fF of the middle node.
    let cap = stored.pi[0].total() - 1.0;
    assert!((stored.elmore(crate::Rf::Rise)[0] - (5.0 + 10.0 * cap)).abs() < 1e-9);
    assert_fresh(&mut t, &db, &o, None);
    // Moving g2 drops the network in the same transaction; the estimate comes back.
    let g2 = inst(&db, "g2");
    let mut tx = db.begin();
    tx.place(
        g2,
        Point { x: 0, y: 0 },
        Orient::N,
        craft_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = tx.commit("move");
    sync(&mut t, &db, &o, &mut p);
    t.update(&Job::new(None)).unwrap();
    let after = t.wire.as_ref().unwrap().nets[flat].clone().unwrap();
    assert_eq!(after.rc, RcState::Estimated);
    assert!(after.same_bits(&before));
    assert_fresh(&mut t, &db, &o, None);
}

/// A stored network with a loop (a 20 kOhm resistor from the driver to the sink beside the
/// line) is timed with its loop, not with the estimate: the Elmore delay is the exact first
/// moment of the network, the net has no note of an unusable network, and the timer equals a
/// fresh one before and after the edit that drops the network (needs `SC_SKY130_HD`).
#[test]
fn a_stored_network_with_a_loop_is_timed_with_its_loop() {
    use crate::para::RcState;
    let (mut db, o, mut p, mut t) = stores(0.125, 1.0);
    let (net, mut rc, rc_corner) = n2_network(&db);
    rc.res.push((0, 2, 20.0));
    let flat = t.graph_net(net).unwrap() as usize;
    let before = t.wire.as_ref().unwrap().nets[flat].clone().unwrap();
    let mut tx = db.begin();
    tx.set_parasitics(&rc_corner, vec![(net, rc)]).unwrap();
    let _ = tx.commit("extract");
    sync(&mut t, &db, &o, &mut p);
    t.update(&Job::new(None)).unwrap();
    let stored = t.wire.as_ref().unwrap().nets[flat].clone().unwrap();
    assert_eq!(stored.rc, RcState::Stored);
    // Nodes 1 and 2 with 1 fF and the sink capacitance; the conductances are 0.2 (0-1), 0.2
    // (1-2) and 0.05 (0-2) per kOhm.
    let c2 = stored.pi[0].total() - 1.0;
    let (a, b, d) = (0.4, -0.2, 0.25);
    let det = a * d - b * b;
    let v2 = (a * c2 - b * 1.0) / det;
    assert!(
        (stored.elmore(crate::Rf::Rise)[0] - v2).abs() < 1e-9,
        "{} {v2}",
        stored.elmore(crate::Rf::Rise)[0]
    );
    // The tree without the loop resistor is slower.
    assert!(v2 < 5.0 + 10.0 * c2 - 1e-3);
    assert_fresh(&mut t, &db, &o, None);
    let g2 = inst(&db, "g2");
    let mut tx = db.begin();
    tx.place(
        g2,
        Point { x: 0, y: 0 },
        Orient::N,
        craft_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = tx.commit("move");
    sync(&mut t, &db, &o, &mut p);
    t.update(&Job::new(None)).unwrap();
    let after = t.wire.as_ref().unwrap().nets[flat].clone().unwrap();
    assert_eq!(after.rc, RcState::Estimated);
    assert!(after.same_bits(&before));
    assert_fresh(&mut t, &db, &o, None);
}

/// A fresh timer with the knobs `k` of `db` at `o`, up to date.
fn fresh_with(db: &Db, o: &dyn PlacementView, k: &TimingKnobs) -> Timer {
    let k = TimingKnobs {
        check_full: false,
        ..k.clone()
    };
    let (mut f, _) = Timer::new_placed(
        &db.snapshot(),
        o,
        &mut Estimator::new(),
        &k,
        &wire(),
        None,
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    f.update_full(&Job::new(None)).unwrap();
    f
}

/// A stored network is timed whatever `timing.wire` says: with `none` the net that has one has
/// a wire, every other net has none, and the edit that drops the network gives the timer of a
/// design without parasitics back, bit for bit. Without stored networks the timer has no wire
/// model at all (needs `SC_SKY130_HD`).
#[test]
fn a_stored_network_is_timed_with_wire_none() {
    use crate::para::RcState;
    let k = TimingKnobs {
        wire: "none".to_owned(),
        ..knobs(0.125, 1.0)
    };
    let (mut db, o, mut p, mut t) = stores_with(&k);
    assert!(t.wire.is_none(), "no stored network: no wire model");
    let plain = readout(&mut t);
    let (net, rc, rc_corner) = n2_network(&db);
    let flat = t.graph_net(net).unwrap() as usize;
    let mut tx = db.begin();
    tx.set_parasitics(&rc_corner, vec![(net, rc)]).unwrap();
    let _ = tx.commit("extract");
    sync(&mut t, &db, &o, &mut p);
    t.update(&Job::new(None)).unwrap();
    let model = t.wire.as_ref().expect("a wire model for the network");
    let stored = model.nets[flat].clone().expect("the net has its network");
    assert_eq!(stored.rc, RcState::Stored);
    let cap = stored.pi[0].total() - 1.0;
    assert!((stored.elmore(crate::Rf::Rise)[0] - (5.0 + 10.0 * cap)).abs() < 1e-9);
    assert_eq!(
        model.nets.iter().flatten().count(),
        1,
        "only the net with a network has a wire"
    );
    assert_ne!(readout(&mut t), plain, "the network changes the timing");
    assert_eq!(readout(&mut t), readout(&mut fresh_with(&db, &o, &k)));
    // A move of g2 drops the network: no wire again, and the numbers of the plain design.
    let g2 = inst(&db, "g2");
    let mut tx = db.begin();
    tx.place(
        g2,
        Point { x: 0, y: 0 },
        Orient::N,
        craft_db::PlaceStatus::Placed,
    )
    .unwrap();
    let _ = tx.commit("move");
    sync(&mut t, &db, &o, &mut p);
    t.update(&Job::new(None)).unwrap();
    assert!(t.wire.as_ref().unwrap().nets[flat].is_none());
    assert_eq!(readout(&mut t), plain);
    assert_eq!(readout(&mut t), readout(&mut fresh_with(&db, &o, &k)));
}

/// The gain mode does not read the driver waveforms, so the timer build gives none of the notes of the
/// arcs without a CCS waveform (`PackedLib::wave_notes`), also for a library without CCS data.
#[test]
fn the_build_gives_no_wave_notes_unless_the_waveform_model_is_selected() {
    let (db, _) = chain();
    let o = overlay(&db);
    let (_, notes) = Timer::from_db(
        &db,
        &o,
        &mut Estimator::new(),
        &TimingKnobs {
            delay_calc: "gain".to_owned(),
            ..knobs(0.125, 1.0)
        },
        &wire(),
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    let codes: Vec<_> = notes
        .iter()
        .map(|d| d.code().as_str())
        .filter(|c| ["TIM0425", "TIM0426", "TIM0427", "TIM0428"].contains(c))
        .collect();
    assert!(codes.is_empty(), "{codes:?}");
}

/// The build note counts the nets by origin, whatever `timing.wire` says: with a network, with
/// no network, and with one that is not usable.
#[test]
fn the_build_note_counts_nets_by_origin_for_both_wire_knobs() {
    for wire_knob in ["none", "steiner"] {
        for usable in [true, false] {
            let (mut db, _) = chain();
            let (net, mut rc, rc_corner) = n2_network(&db);
            if !usable {
                rc.res.pop();
            }
            let mut tx = db.begin();
            tx.set_parasitics(&rc_corner, vec![(net, rc)]).unwrap();
            let _ = tx.commit("extract");
            let o = overlay(&db);
            let k = TimingKnobs {
                wire: wire_knob.to_owned(),
                ..knobs(0.125, 1.0)
            };
            let (_, notes) =
                Timer::from_db(&db, &o, &mut Estimator::new(), &k, &wire(), &Job::new(None))
                    .unwrap_or_else(|d| panic!("{d:?}"));
            let n: Vec<_> = notes
                .iter()
                .filter(|d| *d.code() == crate::codes::PARASITICS_USED)
                .collect();
            assert_eq!(n.len(), 1, "{wire_knob} {usable}");
            let m = &n[0].message;
            let (used, bad) = if usable { (1, 0) } else { (0, 1) };
            assert!(
                m.starts_with(&format!(
                    "{used} nets are timed with stored parasitics; estimated: "
                )),
                "{wire_knob} {usable}: {m}"
            );
            assert!(
                m.ends_with(&format!(", {bad} with a network that is not usable")),
                "{wire_knob} {usable}: {m}"
            );
            assert!(!m.contains("dropped"), "{m}");
        }
    }
}

/// A move evaluated on a timer with `timing.wire = none` and a stored network times the nets
/// of the move without their network (the edit drops it) and puts everything back: the
/// readout, the wire model and its fallbacks are the same after it.
#[test]
fn a_move_evaluated_with_wire_none_leaves_the_stored_network_in_place() {
    let k = TimingKnobs {
        wire: "none".to_owned(),
        ..knobs(0.125, 1.0)
    };
    let (mut db, o, mut p, mut t) = stores_with(&k);
    let (net, rc, rc_corner) = n2_network(&db);
    let mut tx = db.begin();
    tx.set_parasitics(&rc_corner, vec![(net, rc)]).unwrap();
    let _ = tx.commit("extract");
    sync(&mut t, &db, &o, &mut p);
    t.update(&Job::new(None)).unwrap();
    let flat = t.graph_net(net).unwrap() as usize;
    let model = t.wire.clone();
    let before = readout(&mut t);
    let mv = crate::Move::Resize {
        inst: inst(&db, "g2"),
        to: crate::incr::tests::common::sky130()
            .cell("sky130_fd_sc_hd__buf_2")
            .unwrap(),
    };
    t.evaluate(&mv, Scenario(0), u32::MAX, &o, &mut p, &Job::new(None))
        .unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(t.wire, model, "the model is put back");
    assert!(t.wire.as_ref().unwrap().nets[flat].is_some());
    assert_eq!(readout(&mut t), before);
}
