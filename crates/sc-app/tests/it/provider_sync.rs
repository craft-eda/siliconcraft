//! The step model M1 and the incremental sync of its provider (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; short names"
)]

use sc_api::knob::{KnobValue, KnobValues, Knobs as _};
use sc_core::id::{InstId, NetId};
use sc_kernel::Analyses;
use sc_kernel::{Ctx, run_at};
use sc_opt::provider::ProviderOpts;
use sc_opt::provider::{NetlistTiming, ProviderScope, StepFigures};
use sc_opt::step_model;
use sc_synth::net_region::{NetView, design_gates, import_region};
use sc_synth::{Bounds, CellLine, DelayMode, LitNets, MatchDelay, MatchLib, NoWire};
use sc_timing::TimingKnobs;
use sc_timing::{El, Scenario, WireKnobs};

use super::synth_map::{call, knob, registry, scoped, sky130, timed_ctx};

/// The live nets of the design.
fn live_nets(c: &Ctx) -> Vec<NetId> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    (0..d.nets.len())
        .map(NetId::new)
        .filter(|&n| d.nets.is_alive(n))
        .collect()
}

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter()
        .map(|x| if x.is_nan() { u64::MAX } else { x.to_bits() })
        .collect()
}

/// The mapped chain at 300 ps, ready for a critical remap of every gate.
fn mapped() -> Ctx {
    let reg = registry();
    let mut c = timed_ctx(&reg, 300);
    call(&reg, &mut c).unwrap();
    knob(&mut c, "map.critical_slack", KnobValue::Float(1e9));
    c
}

fn remap(c: &mut Ctx) {
    let reg = registry();
    let out = scoped(c, &reg, "critical", "slack").unwrap();
    assert!(out["scope"]["replaced"].as_u64().unwrap() > 0, "{out}");
}

#[test]
fn sync_after_a_splice_equals_a_fresh_provider() {
    let mut c = mapped();
    let mut p = NetlistTiming::for_model_in(&c.db, &c.env).unwrap();
    let before = c.db.snapshot().epoch;
    remap(&mut c);
    assert_ne!(c.db.snapshot().epoch, before);
    p.sync(&c.db, &c.env.job).unwrap();
    let nets = live_nets(&c);
    let got = p.net_slack_ready(&nets, &c.env.job).unwrap();
    let mut fresh = NetlistTiming::for_model(&c.db.snapshot(), &c.env).unwrap();
    let want = fresh.net_slack_ready(&nets, &c.env.job).unwrap();
    assert!(got.iter().any(|s| s.is_finite()));
    assert_eq!(bits(&got), bits(&want));
    assert_eq!(p.table_rebuilds(), 0);
    assert!(p.timer_rebuilds().is_empty(), "{:?}", p.timer_rebuilds());
    let (a, b) = (p.figures().unwrap(), fresh.figures().unwrap());
    assert_eq!(a, b);
}

#[test]
fn sync_after_an_undo_equals_the_provider_before_the_splice() {
    let mut c = mapped();
    let nets = live_nets(&c);
    let mut p = NetlistTiming::for_model_in(&c.db, &c.env).unwrap();
    let start = p.net_slack_ready(&nets, &c.env.job).unwrap();
    remap(&mut c);
    p.sync(&c.db, &c.env.job).unwrap();
    c.db.undo().unwrap();
    c.db.discard_redo();
    p.sync(&c.db, &c.env.job).unwrap();
    let back = p.net_slack_ready(&nets, &c.env.job).unwrap();
    assert_eq!(bits(&back), bits(&start));
    assert_eq!(p.table_rebuilds(), 0);
    assert!(p.timer_rebuilds().is_empty(), "{:?}", p.timer_rebuilds());
}

/// The slack bits of every live net of the provider the manager serves for the step model.
fn leased_bits(an: &mut Analyses, c: &mut Ctx, nets: &[NetId]) -> (Vec<u64>, StepFigures) {
    let knobs = c.env.knobs.clone();
    let mut l = an
        .lease::<NetlistTiming>(&c.db, &mut c.env, ProviderScope::StepModel, knobs)
        .unwrap();
    let bits = bits(&l.net_slack_ready(nets, &c.env.job).unwrap());
    let figures = l.figures().unwrap();
    an.give_back(&c.db, l);
    (bits, figures)
}

#[test]
fn a_provider_the_manager_syncs_equals_a_fresh_build_and_is_served_once() {
    let mut c = mapped();
    let nets = live_nets(&c);
    let mut an = Analyses::new();
    // The remap sets knobs of the step: they are part of the key, so they are set first.
    remap(&mut c);
    c.db.undo().unwrap();
    c.db.discard_redo();
    leased_bits(&mut an, &mut c, &nets);
    // Edits the manager did not see: the remap and its take-back, then the remap again.
    remap(&mut c);
    c.db.undo().unwrap();
    c.db.discard_redo();
    remap(&mut c);
    let live = live_nets(&c);
    let (got, figures) = leased_bits(&mut an, &mut c, &live);
    let mut fresh = NetlistTiming::for_model(&c.db.snapshot(), &c.env).unwrap();
    assert_eq!(
        got,
        bits(&fresh.net_slack_ready(&live, &c.env.job).unwrap())
    );
    assert_eq!(figures, fresh.figures().unwrap());
    let s = an.stats();
    assert_eq!(s.len(), 1);
    assert_eq!((s[0].1.builds, s[0].1.syncs, s[0].1.rebuilds), (1, 1, 0));
    // The same epoch again: served without a sync.
    leased_bits(&mut an, &mut c, &live);
    assert_eq!(an.stats()[0].1.reused, 1);
}

#[test]
fn a_provider_of_another_database_or_other_knobs_is_never_served() {
    let mut c = mapped();
    let nets = live_nets(&c);
    let mut an = Analyses::new();
    leased_bits(&mut an, &mut c, &nets);
    // A fork is another database, so another value.
    let mut forked = Ctx::new(c.db.fork());
    forked.env.knobs = c.env.knobs.clone();
    let fnets = live_nets(&forked);
    leased_bits(&mut an, &mut forked, &fnets);
    assert_eq!(an.stats()[0].1.builds, 2);
    // A knob value that differs gives another key, in the same database: built again.
    let before = an.stats()[0].1;
    knob(&mut forked, "timing.gain_target", KnobValue::Float(6.0));
    leased_bits(&mut an, &mut forked, &fnets);
    let after = an.stats()[0].1;
    assert_eq!(after.builds, before.builds + 1);
    assert_eq!(after.reused, before.reused);
}

#[test]
fn slack_reads_are_the_same_at_any_thread_count() {
    let c = mapped();
    let nets = live_nets(&c);
    let read = || {
        let mut p = NetlistTiming::for_model(&c.db.snapshot(), &c.env).unwrap();
        bits(&p.net_slack_ready(&nets, &c.env.job).unwrap())
    };
    let one = run_at(1, read).unwrap();
    assert_eq!(run_at(8, read).unwrap(), one);
}

#[test]
fn the_m1_region_model_reads_the_gain_target_and_the_fanout_term() {
    let libs = sky130();
    let lib = MatchLib::new(libs, &sc_synth::DontUse::default()).unwrap();
    let tk = TimingKnobs {
        gain_target: 6.0,
        ..TimingKnobs::default()
    };
    let m1 = step_model::region_model(libs, &lib, &tk);
    let at6 = CellLine::new(libs, &lib, 6.0, true);
    let at4 = CellLine::new(libs, &lib, 4.0, true);
    let cell = libs.cell("sky130_fd_sc_hd__nand2_1").unwrap();
    let delay = |m: &CellLine| {
        // Pin 0 and the fanout term at a 20 fF load.
        m.pin_delay(cell, 0, 20.0).unwrap() + m.fanout_delay(20.0, cell)
    };
    assert_eq!(delay(&m1), delay(&at6));
    assert_ne!(delay(&m1), delay(&at4));
}

#[test]
fn a_given_map_gain_fanout_term_or_buffered_says_so_with_app1439() {
    let mut k = KnobValues::new();
    for r in registry().knobs() {
        k.insert(r.name.clone(), r.default.clone());
    }
    let tk = TimingKnobs::default();
    let notes = step_model::notes(&k, &tk);
    assert!(notes.is_empty(), "{notes:?}");
    k.insert("map.gain".into(), KnobValue::Float(5.0));
    k.mark_given("map.gain");
    k.insert("map.fanout_term".into(), KnobValue::Bool(false));
    k.mark_given("map.fanout_term");
    k.insert("timing.buffered".into(), KnobValue::Str("on".into()));
    k.mark_given("timing.buffered");
    k.insert(
        "timing.delay_calc".into(),
        KnobValue::Str("correlate".into()),
    );
    k.mark_given("timing.delay_calc");
    k.insert("timing.wire".into(), KnobValue::Str("steiner".into()));
    k.mark_given("timing.wire");
    let notes = step_model::notes(&k, &tk);
    assert_eq!(notes.len(), 5, "{notes:?}");
    for n in &notes {
        assert_eq!(n.code().as_str(), "APP1439");
        assert!(n.message.contains("model `m1`"), "{}", n.message);
    }
    assert_eq!(
        notes[0].message,
        "the step times with the model `m1`, which fixes `map.gain` at `timing.gain_target` = 4; the value `5` given for the step is not used"
    );
    assert_eq!(
        notes[1].message,
        "the step times with the model `m1`, which fixes `map.fanout_term` at true; the value `false` given for the step is not used"
    );
    assert_eq!(
        notes[2].message,
        "the step times with the model `m1`, which fixes `timing.buffered` at \"off\"; the value `on` given for the step is not used"
    );
    assert_eq!(
        notes[3].message,
        "the step times with the model `m1`, which fixes `timing.delay_calc` at \"gain\"; the value `correlate` given for the step is not used"
    );
    assert_eq!(
        notes[4].message,
        "the step times with the model `m1`, which fixes `timing.wire` at \"none\"; the value `steiner` given for the step is not used"
    );
    // The fixed value of `map.gain` is the gain target the step reads.
    let tk6 = TimingKnobs {
        gain_target: 6.0,
        ..TimingKnobs::default()
    };
    let notes = step_model::notes(&k, &tk6);
    assert!(
        notes[0].message.contains("`timing.gain_target` = 6;"),
        "{}",
        notes[0].message
    );
}

fn bounds_bits(b: &Bounds) -> Vec<Vec<u64>> {
    [&b.arrival, &b.required, &b.load]
        .iter()
        .map(|v| v.iter().map(|x| x.to_bits()).collect())
        .collect()
}

/// The times of regions cut from the gates of the design after a splice, read through the
/// synced provider and through a fresh one: bit for bit equal. The second half of the gates
/// holds the cells the splice made, and its outputs feed the first half and the sinks the
/// splice moved, so the pin tables after the patch decide the required times and the loads.
#[test]
fn the_times_of_a_region_after_a_splice_equal_a_fresh_provider() {
    let mut c = mapped();
    let mut p = NetlistTiming::for_model_in(&c.db, &c.env).unwrap();
    remap(&mut c);
    p.sync(&c.db, &c.env.job).unwrap();
    assert_eq!(p.table_rebuilds(), 0);
    let mut fresh = NetlistTiming::for_model(&c.db.snapshot(), &c.env).unwrap();
    let snap = c.db.snapshot();
    let d = &snap.design;
    let view = NetView::new(d);
    let mut cuts = 0;
    for (m, gates) in design_gates(d, &std::collections::BTreeSet::new()).unwrap() {
        let all: Vec<InstId> = gates.iter().map(|g| g.inst).collect();
        let half = all.len() / 2;
        for part in [&all[..], &all[half..], &all[..half]] {
            if part.is_empty() {
                continue;
            }
            let r = import_region(d, &view, m, part).unwrap();
            let ids: Vec<InstId> = r.region.gates.iter().map(|x| x.1).collect();
            let got = p
                .times_in(&r.nets, &ids, &r.region.leaves, &r.outputs, &c.env.job)
                .unwrap();
            let want = fresh
                .times_in(&r.nets, &ids, &r.region.leaves, &r.outputs, &c.env.job)
                .unwrap();
            assert!(got.required.iter().any(|x| x.is_finite()));
            assert_eq!(bounds_bits(&got), bounds_bits(&want));
            cuts += 1;
        }
    }
    assert!(cuts >= 2);
}

/// The sky130 library with every table value times `k`, as the corner `slow`.
fn slow_corner(k: f64) -> sc_db::LibSet {
    let mut s = sky130().clone();
    "slow".clone_into(&mut s.corner);
    for l in &mut s.libs {
        let lib = std::sync::Arc::make_mut(&mut l.library);
        for m in &mut lib.masters {
            for a in &mut m.arcs {
                let n = std::sync::Arc::make_mut(&mut a.tables);
                for t in [
                    &mut n.cell_rise,
                    &mut n.cell_fall,
                    &mut n.rise_transition,
                    &mut n.fall_transition,
                ]
                .into_iter()
                .flatten()
                {
                    t.values.iter_mut().for_each(|v| *v *= k);
                }
            }
        }
    }
    s
}

/// Every read of the loop is the worst over the scenarios: the seeds, the keep rule and the
/// figures. The gain mode of the step model times the first corner only (`TIM0805`), so the
/// provider is read in the mode of the tables, which times both corners.
#[test]
fn the_reads_are_the_worst_over_the_scenarios() {
    let mut c = mapped();
    let first = c.db.snapshot().design.corners[0].name.clone();
    let mut t = c.db.begin();
    t.add_corner("slow", "slow", slow_corner(2.0)).unwrap();
    let def = |name: &str, corner: &str| sc_db::ScenarioDef {
        name: name.to_owned(),
        corner: corner.to_owned(),
        mode: "default".to_owned(),
        setup: true,
        hold: true,
    };
    t.set_scenarios(vec![def("typ", &first), def("slow", "slow")])
        .unwrap();
    let _ = t.commit("scenarios");
    let tk = TimingKnobs::from_values(&c.env.knobs).unwrap();
    let wk = WireKnobs::from_values(&c.env.knobs).unwrap();
    let mut p = NetlistTiming::new(
        &c.db.snapshot(),
        &tk,
        &wk,
        ProviderOpts {
            delay: DelayMode::Nldm,
        },
        Box::new(NoWire),
        LitNets::default(),
        &c.env.job,
    )
    .unwrap();
    let nets = live_nets(&c);
    let ready = p.net_slack_ready(&nets, &c.env.job).unwrap();
    let worst = p.net_slack(&nets, &c.env.job).unwrap();
    assert_eq!(bits(&ready), bits(&worst));
    // The slow corner decides: no net is better than in the first scenario, some are worse.
    let tm = p.timer_mut();
    let mut slower = 0;
    for (&n, r) in nets.iter().zip(&ready) {
        let Some(f) = tm.graph_net(n) else { continue };
        let v = tm.graph().nets.driver[f as usize];
        if v == sc_timing::graph::NONE {
            continue;
        }
        let one = tm
            .slack(sc_timing::VertexId(v), Scenario(0), El::Late)
            .unwrap()
            .map_or(f64::INFINITY, |[a, b]| a.min(b));
        assert!(*r <= one, "net {}: {r} > {one}", n.raw());
        slower += usize::from(*r < one);
    }
    assert!(slower > 0);
    let f = p.figures().unwrap();
    let tm = p.timer_mut();
    let (w0, t0) = tm.wns_tns(Scenario(0), El::Late).unwrap();
    let (w1, t1) = tm.wns_tns(Scenario(1), El::Late).unwrap();
    assert!(w1.unwrap() < w0.unwrap());
    assert_eq!(f.wns_ps.unwrap().to_bits(), w1.unwrap().to_bits());
    assert_eq!(f.tns_ps.to_bits(), (t0 + t1).to_bits());
    // The violating endpoints are those of both scenarios.
    let violators = |tm: &mut sc_timing::Timer, s: u16| {
        let g = tm.timing_ready(Scenario(s)).unwrap();
        g.ready().violating_endpoints(El::Late).len() as u64
    };
    let (v0, v1) = (violators(tm, 0), violators(tm, 1));
    assert!(v1 > 0);
    assert_eq!(f.violators, v0 + v1);
    assert!(f.wns_fixed.unwrap() < 0);
}
