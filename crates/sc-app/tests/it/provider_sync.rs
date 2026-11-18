//! The step model M1 and the incremental sync of its provider (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::knob::{KnobValue, KnobValues};
use sc_app::{NetlistTiming, StepModel};
use sc_core::id::NetId;
use sc_kernel::{Ctx, run_at};
use sc_synth::{CellLine, MatchDelay, MatchLib};
use sc_timing::TimingKnobs;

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
    let mut p = NetlistTiming::for_model_in(&c.db, StepModel::M1, &c.env).unwrap();
    let before = c.db.snapshot().epoch;
    remap(&mut c);
    assert_ne!(c.db.snapshot().epoch, before);
    p.sync(&c.db, &c.env.job).unwrap();
    let nets = live_nets(&c);
    let got = p.net_slack_ready(&nets, &c.env.job).unwrap();
    let mut fresh = NetlistTiming::for_model(&c.db.snapshot(), StepModel::M1, &c.env).unwrap();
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
    let mut p = NetlistTiming::for_model_in(&c.db, StepModel::M1, &c.env).unwrap();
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

#[test]
fn slack_reads_are_the_same_at_any_thread_count() {
    let c = mapped();
    let nets = live_nets(&c);
    let read = || {
        let mut p = NetlistTiming::for_model(&c.db.snapshot(), StepModel::M1, &c.env).unwrap();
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
    let m1 = StepModel::M1.region_model(libs, &lib, &tk);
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
fn a_given_map_gain_fanout_term_or_buffered_says_so_with_app1428() {
    let mut k = KnobValues::new();
    for r in registry().knobs() {
        k.insert(r.name.clone(), r.default.clone());
    }
    let notes = StepModel::M1.notes(&k);
    assert!(notes.is_empty(), "{notes:?}");
    k.insert("map.gain".into(), KnobValue::Float(5.0));
    k.mark_given("map.gain");
    k.insert("map.fanout_term".into(), KnobValue::Bool(false));
    k.mark_given("map.fanout_term");
    k.insert("timing.buffered".into(), KnobValue::Str("on".into()));
    k.mark_given("timing.buffered");
    let notes = StepModel::M1.notes(&k);
    assert_eq!(notes.len(), 3, "{notes:?}");
    for n in &notes {
        assert_eq!(n.code().as_str(), "APP1428");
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
}
