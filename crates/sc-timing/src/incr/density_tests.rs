//! The density term of the signal capacitance on a placed timer (needs `SC_SKY130_HD`): the nets
//! carry the term from the map of the timer, a patched timer equals a fresh build that takes the
//! same map, a bulk change of the placement makes a new map, with the term unset nothing
//! changes, and the values are the same at any thread count.
#![allow(clippy::float_cmp, clippy::unwrap_used, reason = "tests")]

use craft_core::geom::{Orient, Point, Rect};
use craft_db::{Db, PlaceStatus};
use craft_kernel::Job;

use super::cone_tests::placed_chain;
use crate::incr::edit::tests::{inst, timer};
use crate::incr::tests::common;
use crate::{El, Scenario, Timer, TimingKnobs, WireKnobs};

const ENDS: [&str; 4] = ["f1/D", "out0", "out1", "out2"];
const SLOPE: f64 = 40.0;

fn steiner() -> TimingKnobs {
    TimingKnobs {
        wire: "steiner".to_owned(),
        ..crate::timer::tests::knobs()
    }
}

/// The tile of the fitted pair with the slopes of these tests, in um.
const TILE: f64 = 10.0;

fn with_slope(v: f64) -> WireKnobs {
    WireKnobs {
        signal_c_slope_ff: v,
        signal_density_tile_um: TILE,
        ..WireKnobs::default()
    }
}

fn build(db: &Db, wk: &WireKnobs) -> (Timer, Vec<craft_api::diag::Diagnostic>) {
    let (mut t, notes) = Timer::from_db_committed(db, &steiner(), wk, &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    (t, notes)
}

/// The late setup slack bits of the endpoints.
fn slacks(t: &mut Timer) -> Vec<[u64; 2]> {
    ENDS.iter()
        .map(|n| {
            let Some(v) = t.vertex(n) else {
                return [f64::INFINITY.to_bits(); 2];
            };
            t.slack(v, Scenario(0), El::Late)
                .unwrap()
                .unwrap_or([f64::INFINITY; 2])
                .map(f64::to_bits)
        })
        .collect()
}

/// Moves instance `name` to `(x, y)` DBU, one commit.
fn move_to(db: &mut Db, name: &str, x: i32, y: i32) {
    let i = inst(db, name);
    let mut t = db.begin();
    t.place(i, Point { x, y }, Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("move");
}

/// The wire capacitance of each net of the timer, summed over the edges of its RC tree, and the
/// box of its pins in DBU, with the sink count.
fn nets_of(t: &Timer, db: &Db) -> Vec<(f64, Rect, usize, f64)> {
    let snap = db.snapshot();
    let at = craft_db::DesignPlacement::of(db.id(), &snap);
    let p = t.net_parasitics(&at).unwrap().unwrap();
    p.nets
        .iter()
        .map(|n| {
            let c: f64 = n.rc.edge_c.iter().sum();
            let b = crate::para::density::box_of(n.tree.nodes.iter().copied()).unwrap();
            #[allow(clippy::cast_precision_loss, reason = "a length")]
            let um = n.tree.length() as f64 / p.dbu_per_um;
            (c, b, n.pins.len() - 1, um)
        })
        .collect()
}

#[test]
fn a_net_carries_the_rise_of_the_density_over_its_pin_box() {
    let db = placed_chain();
    let (flat, _) = build(&db, &WireKnobs::default());
    let (dense, _) = build(&db, &with_slope(SLOPE));
    let ctx = dense.wire_ctx.as_ref().unwrap();
    let term = ctx
        .density
        .as_ref()
        .expect("the term of a timer with a slope");
    assert!(flat.wire_ctx.as_ref().unwrap().density.is_none());
    let (a, b) = (nets_of(&flat, &db), nets_of(&dense, &db));
    assert_eq!(a.len(), b.len());
    let mut rhos = Vec::new();
    for ((c0, bx, sinks, um), (c1, ..)) in a.iter().zip(&b) {
        let rho = term.map.rho(*bx);
        // The rise per um of the detoured length, times the detoured length.
        let factor = ctx.detour.as_ref().map_or(1.0, |d| d.factor(*sinks));
        let want = c0 + SLOPE * rho * factor * um;
        assert!(
            (c1 - want).abs() < 1e-9 * want.max(1.0),
            "{c1} against {want}"
        );
        rhos.push(rho);
    }
    // The nets are in regions of different density, so the rates differ.
    assert!(rhos.iter().any(|&r| r > 0.0));
    assert!(rhos.windows(2).any(|w| w[0] != w[1]), "{rhos:?}");
}

#[test]
fn no_slope_builds_no_map_and_is_what_a_slope_of_zero_gives() {
    let db = placed_chain();
    let (mut unset, notes) = build(&db, &WireKnobs::default());
    assert!(unset.wire_ctx.as_ref().unwrap().density.is_none());
    let note: Vec<_> = notes
        .iter()
        .filter(|n| *n.code() == crate::codes::WIRE_NO_SLOPE)
        .collect();
    assert_eq!(note.len(), 1, "{notes:?}");
    let (mut zero, notes) = build(&db, &with_slope(0.0));
    assert!(zero.wire_ctx.as_ref().unwrap().density.is_none());
    assert!(
        notes
            .iter()
            .all(|n| *n.code() != crate::codes::WIRE_NO_SLOPE),
        "{notes:?}"
    );
    assert_eq!(slacks(&mut unset), slacks(&mut zero));
    // A slope changes the slack.
    let (mut set, notes) = build(&db, &with_slope(SLOPE));
    assert!(
        notes
            .iter()
            .all(|n| *n.code() != crate::codes::WIRE_NO_SLOPE)
    );
    assert_ne!(slacks(&mut unset), slacks(&mut set));
}

#[test]
fn a_timer_without_placed_wires_gives_no_note_and_ignores_the_slope() {
    let db = placed_chain();
    let k = TimingKnobs {
        wire: "none".to_owned(),
        ..crate::timer::tests::knobs()
    };
    for wk in [WireKnobs::default(), with_slope(SLOPE)] {
        let (_, notes) = Timer::from_db_committed(&db, &k, &wk, &Job::new(None)).unwrap();
        assert!(
            notes
                .iter()
                .all(|n| *n.code() != crate::codes::WIRE_NO_SLOPE),
            "{notes:?}"
        );
    }
    let mut a = timer(&db, &k);
    let (mut t, _) =
        Timer::from_db_committed(&db, &k, &with_slope(SLOPE), &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    assert_eq!(slacks(&mut a), slacks(&mut t));
}

#[test]
fn a_bad_slope_is_its_own_error_in_the_build() {
    let db = placed_chain();
    for v in [-0.5, f64::NAN, f64::INFINITY] {
        let e = Timer::from_db_committed(&db, &steiner(), &with_slope(v), &Job::new(None))
            .err()
            .unwrap();
        assert_eq!(e.code().as_str(), "TIM0453", "{v}");
        assert!(
            e.message.contains("wire.signal_c_slope_ff"),
            "{}",
            e.message
        );
    }
}

/// An edit that moves a cell is patched; the fresh build of the check takes the map of the
/// timer, not one of the new placement, so the two agree. A map made from the new placement
/// would give other wires: a timer built after the edit has other slacks.
#[test]
fn a_patched_timer_equals_a_fresh_build_that_takes_its_map() {
    let mut db = placed_chain();
    let wk = with_slope(SLOPE);
    let (mut t, _) = build(&db, &wk);
    // Far from where the map was made: the boxes of its nets change.
    move_to(&mut db, "g2", 70_000, 90_000);
    t.sync_db(&db, &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    let snap = db.snapshot();
    let at = craft_db::DesignPlacement::of(db.id(), &snap);
    let p = t.take_para();
    let r = t.check_full(&snap, &at, &p, &Job::new(None));
    Timer::put_para(p);
    r.unwrap();
    // A timer built now has another map and other values.
    let (mut again, _) = build(&db, &wk);
    assert_ne!(slacks(&mut t), slacks(&mut again));
    let _ = common::sky130();
}

#[test]
fn the_values_are_the_same_at_1_and_8_threads() {
    let db = placed_chain();
    let at = |n: usize| {
        craft_kernel::run_at(n, || {
            let (mut t, _) = build(&db, &with_slope(SLOPE));
            let m = t.wire_ctx.as_ref().unwrap().density.clone().unwrap();
            (slacks(&mut t), m)
        })
        .unwrap()
    };
    assert_eq!(at(1), at(8));
}

/// The late slack bits of the endpoints and the wire capacitance of each net.
fn state(t: &mut Timer, db: &Db) -> (Vec<[u64; 2]>, Vec<u64>) {
    let caps = nets_of(t, db).iter().map(|n| n.0.to_bits()).collect();
    (slacks(t), caps)
}

/// A bulk change of the placement (`locations_changed`, as the timing-driven global placement
/// calls it) makes the map of the new places: the timer equals one built there, in every slack
/// and every net capacitance. Without it the timer keeps the map of a placement that is gone.
#[test]
fn locations_changed_makes_the_map_of_the_new_places() {
    let mut db = placed_chain();
    let wk = with_slope(SLOPE);
    let (mut t, _) = build(&db, &wk);
    let old = state(&mut t, &db);
    move_to(&mut db, "g2", 70_000, 90_000);
    move_to(&mut db, "g1", 5_000, 60_000);
    t.locations_changed_db(&db).unwrap();
    t.update(&Job::new(None)).unwrap();
    let (mut fresh, _) = build(&db, &wk);
    let new = state(&mut fresh, &db);
    assert_ne!(old, new, "the move changes the timing");
    assert_eq!(state(&mut t, &db), new);
    // A build again of the timer, as `check_patched` makes it, takes the new map.
    let snap = db.snapshot();
    let at = craft_db::DesignPlacement::of(db.id(), &snap);
    let mut p = t.take_para();
    let again = t.fresh(&snap, &at, &mut p, &Job::new(None), true);
    Timer::put_para(p);
    let mut again = again.unwrap();
    again.update(&Job::new(None)).unwrap();
    assert_eq!(state(&mut again, &db), new);
}

/// A sync that builds again for want of a change log makes the map of the new places, as every
/// build again does.
#[test]
fn a_rebuild_without_a_change_log_makes_the_map_of_the_new_places() {
    let mut db = placed_chain();
    let wk = with_slope(SLOPE);
    let (mut t, _) = build(&db, &wk);
    move_to(&mut db, "g2", 70_000, 90_000);
    t.bound = None;
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds_no_log, 1);
    t.update(&Job::new(None)).unwrap();
    let (mut fresh, _) = build(&db, &wk);
    assert_eq!(state(&mut t, &db), state(&mut fresh, &db));
}

/// A slope above 0 is fitted with its tile: without the tile the build is `TIM0454`, which
/// names the slope; the tile is not read for a slope that is unset or 0.
#[test]
fn a_slope_above_zero_needs_its_tile() {
    let db = placed_chain();
    let no_tile = |v: f64| WireKnobs {
        signal_c_slope_ff: v,
        ..WireKnobs::default()
    };
    assert_eq!(WireKnobs::default().signal_density_tile_um, -1.0);
    let e = Timer::from_db_committed(&db, &steiner(), &no_tile(SLOPE), &Job::new(None))
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "TIM0454");
    assert!(
        e.message.contains("wire.signal_density_tile_um"),
        "{}",
        e.message
    );
    assert!(e.message.contains("40"), "{}", e.message);
    for v in [-1.0, 0.0] {
        let (t, _) =
            Timer::from_db_committed(&db, &steiner(), &no_tile(v), &Job::new(None)).unwrap();
        assert!(t.wire_ctx.as_ref().unwrap().density.is_none());
    }
}

/// A timer of the clock network alone has no signal wire: no note of a missing slope, and no
/// error of a slope with no tile. A full timer gives the note.
#[test]
fn a_clock_network_timer_gives_no_note_of_a_missing_slope() {
    let db = placed_chain();
    let k = steiner();
    let note = |notes: &[craft_api::diag::Diagnostic]| {
        notes
            .iter()
            .filter(|n| *n.code() == crate::codes::WIRE_NO_SLOPE)
            .count()
    };
    let (_, full) = build(&db, &WireKnobs::default());
    assert_eq!(note(&full), 1);
    let (_, clk) = crate::skew::ClockNetworkTimer::new(
        &db.snapshot(),
        &k,
        &WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap();
    assert_eq!(note(&clk), 0, "{clk:?}");
    let slope_only = WireKnobs {
        signal_c_slope_ff: SLOPE,
        ..WireKnobs::default()
    };
    crate::skew::ClockNetworkTimer::new(&db.snapshot(), &k, &slope_only, &Job::new(None)).unwrap();
}

/// A commit that replaces the placement columns is a bulk change: the sync marks every net and
/// makes the map of the new places, so the timer equals one built there.
#[test]
fn a_bulk_placement_commit_makes_the_map_of_the_new_places() {
    let mut db = placed_chain();
    let wk = with_slope(SLOPE);
    let (mut t, _) = build(&db, &wk);
    let d = db.snapshot().design.clone();
    let (mut x, mut y) = (d.insts.x.clone(), d.insts.y.clone());
    for i in 0..x.len() {
        x.set(i, *x.get(i) / 2);
        y.set(i, *y.get(i) * 3 / 2);
    }
    let mut tx = db.begin();
    tx.replace_place_columns(x, y, d.insts.orient.clone(), d.insts.status.clone())
        .unwrap();
    let _ = tx.commit("squeeze");
    t.sync_db(&db, &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    let (mut fresh, _) = build(&db, &wk);
    assert_eq!(state(&mut t, &db), state(&mut fresh, &db));
}

/// Places every instance of the design again, each with its own `place`, in one commit: what
/// the placement commands write (`place.global`, `place.legalize`, `place.detailed`).
fn place_each(db: &mut Db) {
    let d = db.snapshot().design.clone();
    let mut tx = db.begin();
    for i in (0..d.insts.len()).map(craft_core::id::InstId::new) {
        if !*d.insts.alive.get(i.raw()) {
            continue;
        }
        let at = Point {
            x: *d.insts.x.get(i.raw()) / 2,
            y: *d.insts.y.get(i.raw()) * 3 / 2,
        };
        tx.place(i, at, Orient::N, PlaceStatus::Placed).unwrap();
    }
    let _ = tx.commit("legalize");
}

/// The map of the timer, by allocation.
fn map_of(t: &Timer) -> std::sync::Arc<crate::para::WireDensity> {
    t.wire_ctx
        .as_ref()
        .unwrap()
        .density
        .as_ref()
        .unwrap()
        .map
        .clone()
}

/// A commit that places every cell one by one, as the placement commands do, asks for at least
/// half of the nets again: the sync makes the map of the new places and the timer equals one
/// built there.
#[test]
fn a_commit_that_places_every_cell_makes_the_map_of_the_new_places() {
    let mut db = placed_chain();
    let wk = with_slope(SLOPE);
    let (mut t, _) = build(&db, &wk);
    let old = state(&mut t, &db);
    place_each(&mut db);
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 0, "a local update");
    t.update(&Job::new(None)).unwrap();
    let (mut fresh, _) = build(&db, &wk);
    let new = state(&mut fresh, &db);
    assert_ne!(old, new, "the moves change the timing");
    assert_eq!(state(&mut t, &db), new);
    t.check_patched_db(&db, &Job::new(None)).unwrap();
}

/// An edit that asks for fewer than half of the nets again keeps the map: the same allocation
/// before and after the sync.
#[test]
fn a_single_move_keeps_the_map() {
    let mut db = placed_chain();
    let (mut t, _) = build(&db, &with_slope(SLOPE));
    let before = map_of(&t);
    move_to(&mut db, "g2", 70_000, 90_000);
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 0, "a local update");
    assert!(std::sync::Arc::ptr_eq(&before, &map_of(&t)));
}

/// The bound of a bulk change is half of the nets of the timer, and a timer with no density
/// term has none.
#[test]
fn half_of_the_nets_asked_for_again_is_a_bulk_change() {
    let db = placed_chain();
    let (t, _) = build(&db, &with_slope(SLOPE));
    let n = t.graph.nets.driver.len();
    assert!(n >= 4, "{n}");
    assert!(!t.bulk_for_density(n.div_ceil(2) - 1));
    assert!(t.bulk_for_density(n.div_ceil(2)));
    assert!(t.bulk_for_density(n));
    let (flat, _) = build(&db, &WireKnobs::default());
    assert!(!flat.bulk_for_density(n));
}

/// A timer that is built again builds every net, so it makes the map of the placement it is
/// built at, whatever the cause: here new constraints after a move. The timer equals a fresh one.
#[test]
fn a_rebuild_for_any_cause_makes_the_map_of_its_placement() {
    let mut db = placed_chain();
    let wk = with_slope(SLOPE);
    let (mut t, _) = build(&db, &wk);
    move_to(&mut db, "g2", 70_000, 90_000);
    let mut x = db.begin();
    x.add_constraints(
        "more.sdc",
        "default",
        common::sdc("set_load 12 [get_ports out1]\n", "more.sdc"),
    )
    .unwrap();
    let _ = x.commit("constraints");
    t.sync_db(&db, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds_constraints, 1);
    t.update(&Job::new(None)).unwrap();
    let (mut fresh, _) = build(&db, &wk);
    assert_eq!(state(&mut t, &db), state(&mut fresh, &db));
}

/// A sync with an estimator the timer was not built with asks for every net again (the timer
/// cannot tell which nets moved), so it makes the map of the placement it reads: the timer
/// equals a fresh one.
#[test]
fn a_sync_that_asks_for_every_net_makes_the_map_of_its_placement() {
    let mut db = placed_chain();
    let wk = with_slope(SLOPE);
    let (mut t, _) = build(&db, &wk);
    let before = map_of(&t);
    move_to(&mut db, "f1", 70_000, 90_000);
    let snap = db.snapshot();
    let at = craft_db::DesignPlacement::of(db.id(), &snap);
    let mut other = crate::para::Estimator::new();
    t.sync(&db, &at, &mut other, &Job::new(None)).unwrap();
    assert_eq!(t.incr_stats().rebuilds, 0, "a local update");
    assert!(!std::sync::Arc::ptr_eq(&before, &map_of(&t)));
    t.update(&Job::new(None)).unwrap();
    let (mut fresh, _) = build(&db, &wk);
    assert_eq!(state(&mut t, &db), state(&mut fresh, &db));
}
