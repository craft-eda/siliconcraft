//! The step model M1 and the incremental sync of the timer view (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; short names"
)]

use craft_api::knob::{KnobValue, KnobValues};
use craft_core::id::{InstId, NetId};
use craft_kernel::Analyses;
use craft_kernel::{Ctx, run_at};
use sc_synth::net_region::{NetView, design_gates, import_region};
use sc_synth::{CellLine, MatchDelay, MatchLib};
use sc_timing::TimingKnobs;
use sc_timing::{Figures, Timing};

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
fn sync_after_a_splice_equals_a_fresh_timer() {
    let mut c = mapped();
    let mut p_t = Timing::new(&c.db, &c.env).unwrap();
    let p = p_t.gain(&c.db, &c.env).unwrap();
    let before = c.db.snapshot().epoch;
    remap(&mut c);
    assert_ne!(c.db.snapshot().epoch, before);
    p.sync(&c.db, &c.env.job).unwrap();
    let nets = live_nets(&c);
    let got = p.net_slack(&nets, &c.env.job).unwrap();
    let mut fresh_t = Timing::new(&c.db, &c.env).unwrap();
    let fresh = fresh_t.gain(&c.db, &c.env).unwrap();
    let want = fresh.net_slack(&nets, &c.env.job).unwrap();
    assert!(got.iter().any(|s| s.is_finite()));
    assert_eq!(bits(&got), bits(&want));
    assert_eq!(p.table_rebuilds(), 0);
    assert!(p.timer_rebuilds().is_empty(), "{:?}", p.timer_rebuilds());
    let (a, b) = (p.figures().unwrap(), fresh.figures().unwrap());
    assert_eq!(a, b);
}

#[test]
fn sync_after_an_undo_equals_the_timer_before_the_splice() {
    let mut c = mapped();
    let nets = live_nets(&c);
    let mut p_t = Timing::new(&c.db, &c.env).unwrap();
    let p = p_t.gain(&c.db, &c.env).unwrap();
    let start = p.net_slack(&nets, &c.env.job).unwrap();
    remap(&mut c);
    p.sync(&c.db, &c.env.job).unwrap();
    c.db.undo().unwrap();
    c.db.discard_redo();
    p.sync(&c.db, &c.env.job).unwrap();
    let back = p.net_slack(&nets, &c.env.job).unwrap();
    assert_eq!(bits(&back), bits(&start));
    assert_eq!(p.table_rebuilds(), 0);
    assert!(p.timer_rebuilds().is_empty(), "{:?}", p.timer_rebuilds());
}

/// The slack bits of every live net of the timer view the manager serves for the step model.
fn leased_bits(an: &mut Analyses, c: &mut Ctx, nets: &[NetId]) -> (Vec<u64>, Figures) {
    let key = sc_timing::TimingKey::of(&c.env).unwrap();
    let mut l = an.lease::<Timing>(&c.db, &mut c.env, (), key).unwrap();
    let view = l.gain(&c.db, &c.env).unwrap();
    let bits = bits(&view.net_slack(nets, &c.env.job).unwrap());
    let figures = view.figures().unwrap();
    an.give_back(&c.db, l);
    (bits, figures)
}

#[test]
fn a_timer_the_manager_syncs_equals_a_fresh_build_and_is_served_once() {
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
    let mut fresh_t = Timing::new(&c.db, &c.env).unwrap();
    let fresh = fresh_t.gain(&c.db, &c.env).unwrap();
    assert_eq!(got, bits(&fresh.net_slack(&live, &c.env.job).unwrap()));
    assert_eq!(figures, fresh.figures().unwrap());
    let s = an.stats();
    assert_eq!(s.len(), 1);
    assert_eq!((s[0].1.builds, s[0].1.syncs, s[0].1.rebuilds), (1, 1, 0));
    // The same epoch again: served without a sync.
    leased_bits(&mut an, &mut c, &live);
    assert_eq!(an.stats()[0].1.reused, 1);
    // The step ends: the gain value does not cross it, the next lease builds it again.
    an.end_of_step(&c.db, &|n| n == "timing");
    an.begin_step(&c.db);
    leased_bits(&mut an, &mut c, &live);
    assert_eq!(an.stats()[0].1.builds, 2);
}

#[test]
fn a_timer_of_another_database_or_other_knobs_is_never_served() {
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
        let mut p_t = Timing::new(&c.db, &c.env).unwrap();
        let p = p_t.gain(&c.db, &c.env).unwrap();
        bits(&p.net_slack(&nets, &c.env.job).unwrap())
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
    let m1 = CellLine::gain(libs, &lib, &tk);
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

/// The notes of a step that casts the region cover and times in the gain regime: the two
/// knobs of the cover, then the knobs of the regime.
fn model_notes(k: &KnobValues, tk: &TimingKnobs) -> Vec<craft_api::diag::Diagnostic> {
    let mut n = sc_timing::regime::fixed_notes(
        sc_timing::regime::GAIN_MODEL,
        k,
        &sc_timing::Regime::cover_fixed(tk.gain_target),
    );
    n.extend(sc_timing::Regime::Gain.notes(k));
    n
}

#[test]
fn a_given_map_gain_fanout_term_or_buffered_says_so_with_app1439() {
    let mut k = KnobValues::new();
    for r in registry().knobs() {
        k.insert(r.name.clone(), r.default.clone());
    }
    let tk = TimingKnobs::default();
    let notes = model_notes(&k, &tk);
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
    let notes = model_notes(&k, &tk);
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
    let notes = model_notes(&k, &tk6);
    assert!(
        notes[0].message.contains("`timing.gain_target` = 6;"),
        "{}",
        notes[0].message
    );
}

/// The times of regions cut from the gates of the design after a splice, read through the
/// synced timer view and through a fresh one: bit for bit equal. The second half of the gates
/// holds the cells the splice made, and its outputs feed the first half and the sinks the
/// splice moved, so the pin tables after the patch decide the required times and the loads.
#[test]
fn the_times_of_a_region_after_a_splice_equal_a_fresh_timer() {
    let mut c = mapped();
    let mut p_t = Timing::new(&c.db, &c.env).unwrap();
    let p = p_t.gain(&c.db, &c.env).unwrap();
    remap(&mut c);
    p.sync(&c.db, &c.env.job).unwrap();
    assert_eq!(p.table_rebuilds(), 0);
    let mut fresh_t = Timing::new(&c.db, &c.env).unwrap();
    let fresh = fresh_t.gain(&c.db, &c.env).unwrap();
    let snap = c.db.snapshot();
    let d = &snap.design;
    let view = NetView::new(d);
    let mut cuts = 0;
    for (m, gates) in design_gates(d, &sc_synth::net_region::FixedCells::default()).unwrap() {
        let all: Vec<InstId> = gates.iter().map(|g| g.inst).collect();
        let half = all.len() / 2;
        for part in [&all[..], &all[half..], &all[..half]] {
            if part.is_empty() {
                continue;
            }
            let r = import_region(d, &view, m, part).unwrap();
            let got = sc_synth::region_times(p, &r, &c.env.job).unwrap();
            let want = sc_synth::region_times(fresh, &r, &c.env.job).unwrap();
            assert!(got.outputs.iter().any(|o| o.1 != sc_synth::FS_INF));
            assert_eq!(got, want);
            // The times are those of `Timing::boundary` at the leaf and output nets of the
            // region, with its own gates as the inside.
            let ids: Vec<InstId> = r.region.gates.iter().map(|x| x.1).collect();
            let some = |v: &[craft_core::id::NetId]| v.iter().map(|&n| Some(n)).collect::<Vec<_>>();
            let b = p
                .boundary(
                    r.nets.module,
                    &ids,
                    &some(&r.leaf_nets),
                    &some(&r.output_nets),
                    &c.env.job,
                )
                .unwrap();
            assert_eq!(
                got,
                sc_synth::ModuleTimes::from_boundary(&r.region.leaves, &r.outputs, &b)
            );
            cuts += 1;
        }
    }
    assert!(cuts >= 2);
}
