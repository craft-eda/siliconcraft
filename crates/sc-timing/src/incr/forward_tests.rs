//! The readers that need arrivals and slews only (`Timer::forward_ready`): after a sync they
//! run the forward frontier to the end and no backward vertex, they read what a fresh timer
//! reads, at any thread count, and the `&self` queries assert that nothing is pending. The
//! design is the small sky130 chain of `stores_tests` (needs `SC_SKY130_HD`).

#![allow(
    clippy::many_single_char_names,
    reason = "t is a timer, f a fresh one, o an overlay, p an estimator"
)]

use craft_core::geom::{Orient, Point};
use craft_db::{Db, PlacementOverlay};
use craft_kernel::Job;

use super::stores_tests::{fresh, knobs, stores_with, sync};
use crate::drc::{DrcNets, DrcReport};
use crate::incr::edit::tests::inst;
use crate::para::Estimator;
use crate::{El, Scenario, Timer, TimingKnobs};

/// Moves `g2` and syncs, without `timing.check_full` (it updates): the forward and the
/// backward frontier are pending.
fn moved() -> (Db, PlacementOverlay, Estimator, Timer) {
    let k = TimingKnobs {
        check_full: false,
        ..knobs(0.125, 1.0)
    };
    let (db, mut o, mut p, mut t) = stores_with(&k);
    o.place(
        inst(&db, "g2"),
        Point {
            x: 90_000,
            y: 30_000,
        },
        Orient::N,
    );
    sync(&mut t, &db, &o, &mut p);
    (db, o, p, t)
}

/// The report as text, by names (records and counts, floats as bits).
fn text(t: &Timer, rep: &DrcReport) -> String {
    let mut out: Vec<String> = rep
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
    out.push(format!(
        "{:?} {} {} {} {} {} {}",
        rep.checked,
        rep.no_fanout_limit,
        rep.ideal_nets,
        rep.constant_nets,
        rep.clock_nets,
        rep.no_slew,
        rep.assumed_fanout_loads
    ));
    out.join("\n")
}

/// A sync leaves forward work, and the forward pass marks the backward work; `design_rules` computes the forward work and no
/// backward vertex, and `update` the backward work after it.
#[test]
fn design_rules_after_a_sync_visits_no_backward_vertex() {
    let (_db, _o, _p, mut t) = moved();
    assert!(t.forward_pending());
    let before = t.incr_stats();
    let _ = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    let after = t.incr_stats();
    assert!(after.forward > before.forward, "forward work ran");
    assert_eq!(after.backward, before.backward, "no backward vertex");
    assert_eq!(after.endpoints, before.endpoints, "no endpoint check");
    assert!(!t.forward_pending());
    assert!(
        !t.sv[0].pending.bwd.is_empty(),
        "the forward pass marked backward work that stays pending"
    );
    // The backward work is not lost: `update` computes it.
    t.update(&Job::new(None)).unwrap();
    assert!(t.incr_stats().backward > after.backward);
    assert!(t.sv[0].pending.bwd.is_empty());
}

/// The report after a sync is the report of a fresh timer, and the values read afterwards
/// are those of a fresh timer too.
#[test]
fn design_rules_after_a_sync_equals_a_fresh_timer() {
    let (db, o, _p, mut t) = moved();
    let mut f = fresh(&db, &o, None);
    let a = t
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    let b = f
        .drc_ready(crate::types::Scenario(0))
        .unwrap()
        .design_rules(DrcNets::All);
    assert_eq!(text(&t, &a), text(&f, &b));
    let eps: Vec<_> = t.endpoints().iter().map(|e| e.vertex).collect();
    for v in eps {
        for el in El::ALL {
            let x = t.slack(v, Scenario(0), el).unwrap();
            let y = f.slack(v, Scenario(0), el).unwrap();
            assert_eq!(format!("{x:?}"), format!("{y:?}"));
        }
    }
}

/// The same bits at 1, 8 and 16 threads.
#[test]
fn forward_ready_is_identical_at_any_thread_count() {
    let run = || {
        let (_db, _o, _p, mut t) = moved();
        let rep = t
            .drc_ready(crate::types::Scenario(0))
            .unwrap()
            .design_rules(DrcNets::All);
        (text(&t, &rep), t.incr_stats().backward)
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

/// The `&self` queries refuse a pending frontier in a debug build.
#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "net_limits: forward work pending")]
fn net_limits_asserts_on_a_pending_frontier() {
    let (_db, _o, _p, t) = moved();
    let ix = t.drc_index();
    let _ = t.net_limits(&ix, 0);
}

#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "net_stage: forward work pending")]
fn net_stage_asserts_on_a_pending_frontier() {
    let (_db, o, _p, t) = moved();
    let _ = t.net_stage(0, &o);
}

/// After `forward_ready` the queries pass the assertion, and give what they give on a fresh
/// timer.
#[test]
fn the_queries_run_after_forward_ready() {
    let (db, o, _p, mut t) = moved();
    t.forward_ready(&Job::new(None)).unwrap();
    assert!(!t.forward_pending());
    let mut f = fresh(&db, &o, None);
    f.forward_ready(&Job::new(None)).unwrap();
    let (ix, fx) = (t.drc_index(), f.drc_index());
    for n in 0..t.graph.nets.driver.len() {
        let n = u32::try_from(n).unwrap();
        assert_eq!(
            t.net_limits(&ix, n).map(|l| l.cap),
            f.net_limits(&fx, n).map(|l| l.cap)
        );
        assert_eq!(t.net_stage(n, &o), f.net_stage(n, &o));
        // `flat_net` is the inverse of `design_nets`.
        let members = t.design_nets(n);
        assert_ne!(members.len(), 0);
        for m in members {
            assert_eq!(t.flat_net(m), Some(n));
        }
    }
    // `slew_ready` reads what `slew` gives, per early/late and rise/fall.
    let drivers: Vec<_> = (0..t.graph.nets.driver.len())
        .filter_map(|n| t.net_driver(u32::try_from(n).unwrap()))
        .collect();
    assert_ne!(drivers.len(), 0);
    for v in drivers {
        let want = f.slew(v, Scenario(0)).unwrap();
        assert_eq!(
            t.slew_ready(v, crate::types::Scenario(0))
                .unwrap()
                .map(|e| e.map(f64::to_bits)),
            want.map(|e| e.map(f64::to_bits))
        );
    }
}

/// With latches the forward pass runs to the end whatever the frontier: the borrow reads
/// arrivals at any level. The timer is put into the state of a change that asks for the
/// iteration: every vertex pending, the borrows at their start, the latch flag set. After
/// `forward_ready` the arrivals and slews are those of a settled timer, bit for bit, and no
/// backward vertex ran. Skipping the iteration (computing the frontier with the old borrows)
/// leaves the values of round one and fails this.
#[test]
fn forward_ready_settles_the_borrow_of_latches() {
    let mut f = crate::checks::latch::tests::pipeline();
    f.update(&Job::new(None)).unwrap();
    assert!(
        f.latch_rounds(crate::types::Scenario(0)).unwrap() >= 2,
        "the design borrows"
    );
    let mut t = crate::checks::latch::tests::pipeline();
    t.update(&Job::new(None)).unwrap();
    let start = crate::checks::latch::initial(
        &t.check_env_of(&t.sv[0].tags, &t.sv[0].vals),
        &t.latches,
        &t.endpoints,
    );
    t.sv[0].seeds = start;
    for v in 0..t.graph.vertices() {
        t.mark_fwd(u32::try_from(v).unwrap());
    }
    t.sv[0].pending.latches = true;
    assert!(t.forward_pending());
    let before = t.incr_stats();
    t.forward_ready(&Job::new(None)).unwrap();
    let after = t.incr_stats();
    assert!(!t.forward_pending());
    assert_eq!(after.backward, before.backward);
    let bits = |x: &[f64]| x.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&t.sv[0].vals.arrival), bits(&f.sv[0].vals.arrival));
    assert_eq!(bits(&t.sv[0].vals.slew), bits(&f.sv[0].vals.slew));
}
