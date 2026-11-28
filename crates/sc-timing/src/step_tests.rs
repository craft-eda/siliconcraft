//! The timer of the repair steps as a value of the analysis manager, on the small sky130 design
//! of `incr::tests` (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_core::id::LibCellId;
use sc_db::{Db, DesignPlacement, MasterRef};
use sc_kernel::{Analyses, Env};

use crate::drc::LimitMargin;
use crate::incr::SKIP_DIRTY_NET;
use crate::incr::edit::tests::{PINS, inst, slacks, timer};
use crate::incr::tests::{chain, common};
use crate::{StepCfg, StepTimers, TimingKnobs, WireKnobs};

fn cell(name: &str) -> LibCellId {
    common::sky130()
        .cell(&format!("sky130_fd_sc_hd__{name}"))
        .unwrap()
}

/// Commits the resize of the instance `i` to the cell `to`.
fn resize(db: &mut Db, i: &str, to: &str) {
    let inst = inst(db, i);
    let mut x = db.begin();
    x.set_master(inst, MasterRef::LibCell(cell(to))).unwrap();
    let _ = x.commit("resize");
}

/// What a command that leases the timer reads: the slacks of the named pins, once the request
/// has served the value.
fn read(an: &mut Analyses, env: &mut Env, db: &Db) -> Vec<u64> {
    let (tk, wk) = (TimingKnobs::default(), WireKnobs::default());
    let cfg = StepCfg {
        tk: &tk,
        wk: &wk,
        fanout_fallback: None,
        margin: LimitMargin::of_percent(0.0, 0.0),
    };
    let mut l = an
        .lease::<StepTimers>(db, env, (), cfg.key(11, false))
        .unwrap();
    let snap = db.snapshot();
    let at = DesignPlacement::of(db.id(), &snap);
    let out = {
        let (t, _) = l.get(db, &at, &cfg, &env.job).unwrap();
        t.update(&StepTimers::meter(&env.job)).unwrap();
        slacks(t, &PINS)
    };
    an.give_back(db, l);
    out
}

/// A kept timer synced through the manager reads what a fresh timer reads; the same sync that
/// leaves one dirty net out reads another value for some net. So the comparison with a fresh
/// build is the one that catches a sync that misses a net.
#[test]
fn a_sync_that_skips_one_dirty_net_differs_from_a_fresh_timer() {
    let mut differs = Vec::new();
    for skip in [None, Some(0), Some(1), Some(2)] {
        let (mut db, _) = chain();
        let (mut an, mut env) = (Analyses::new(), Env::default());
        read(&mut an, &mut env, &db);
        an.end_of_step(&db, &|n| n == "step_timers");
        // A resize changes the load of the nets of the pins of the cell.
        resize(&mut db, "g3", "inv_4");
        resize(&mut db, "g1", "inv_2");
        an.begin_step(&db);
        SKIP_DIRTY_NET.with(|s| s.set(skip));
        let got = read(&mut an, &mut env, &db);
        SKIP_DIRTY_NET.with(|s| s.set(None));
        let want = slacks(&mut timer(&db, &TimingKnobs::default()), &PINS);
        match skip {
            None => assert!(got == want, "the unmutated sync differs from a fresh timer"),
            Some(k) => differs.push((k, got != want)),
        }
    }
    assert!(
        differs.iter().any(|d| d.1),
        "no skipped net changed a value: {differs:?}"
    );
}
