//! The trial placement of a top whose blocks (`design.block`) several instances use: each
//! instance is a movable macro of the frame of its block, the pins of the instances have places
//! in the overlay, and a design with no block gives the plain trial (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::assert_is_empty,
    reason = "test code"
)]

use std::sync::Arc;

use craft_api::knob::{KnobValue, Knobs as _};
use craft_core::id::{InstId, ModuleId};
use craft_core::names::NameLookup as _;
use craft_db::block::BlockCopy;
use craft_db::{BlockFrame, BlockFrames, MasterRef};
use craft_kernel::{Ctx, Job, run_at};
use sc_opt::trial::{block_frame, trial_placement, trial_placement_blocks};
use sc_synth::WireTrialKnobs;
use sc_timing::{Boundary, Scenario, Seeding, Timer, TimingKnobs, WireKnobs};

use crate::synth_blocks::{ctx_of, read_sdc, registry, steps};
use crate::timing_blocks::{design, flow, sdc_equal};
use crate::timing_driven::set;

/// The context of the flow with the block `adder` marked and the knobs of the trial.
fn blocks_ctx(uses: usize) -> Ctx {
    let reg = registry();
    let mut c = flow(&reg, design(uses, 0), &sdc_equal(""), false);
    trial_knobs(&mut c);
    c
}

pub(crate) fn trial_knobs(c: &mut Ctx) {
    for d in WireTrialKnobs::defs() {
        c.env.knobs.insert(d.name, d.default);
    }
    set(c, "synth.wire.site", KnobValue::List(vec!["unithd".into()]));
    set(
        c,
        "synth.wire.io_layers_horizontal",
        KnobValue::List(vec!["met3".into()]),
    );
    set(
        c,
        "synth.wire.io_layers_vertical",
        KnobValue::List(vec!["met2".into()]),
    );
    let _ = c.env.events.take_sorted();
}

fn module_named(d: &craft_db::Design, name: &str) -> ModuleId {
    (0..d.modules.len())
        .map(ModuleId::new)
        .find(|&m| d.name(*d.modules.name.get(m.raw())) == name)
        .unwrap()
}

/// The frame of the block `adder` from a copy of it.
fn frame_of(c: &Ctx, k: &WireTrialKnobs) -> (ModuleId, BlockFrame, i128) {
    let snap = c.db.snapshot();
    let m = module_named(&snap.design, "adder");
    let copy = BlockCopy::new(&c.db, m).unwrap();
    let cs = copy.db().snapshot();
    let libs = cs.design.libs.clone().unwrap();
    let d = &cs.design;
    let area: i128 = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .filter_map(|i| match *d.insts.master.get(i) {
            MasterRef::LibCell(l) => Some(libs.master(l).size),
            MasterRef::Module(_) => None,
        })
        .map(|s| i128::from(s.x) * i128::from(s.y))
        .sum();
    (m, block_frame(&cs, k).unwrap(), area)
}

#[test]
fn the_frame_of_a_block_is_its_area_over_the_utilisation_with_its_pins_on_the_edge() {
    let c = blocks_ctx(2);
    let k = WireTrialKnobs::from_values(&c.env.knobs).unwrap();
    let (_, f, area) = frame_of(&c, &k);
    let (w, h) = (i128::from(f.footprint.x), i128::from(f.footprint.y));
    let want = (area as f64 / k.utilisation) as i128;
    // At least the area over the utilisation, and no more than the rounding to whole sites
    // and rows adds.
    assert!(w * h >= want * 99 / 100, "{} against {want}", w * h);
    assert!(w * h <= want * 110 / 100, "{} against {want}", w * h);
    // A square, as far as whole rows go.
    assert!((w - h).abs() * 10 <= w, "{w} by {h}");
    let site = 460;
    assert_eq!(f.footprint.x % site, 0, "whole sites");
    assert_eq!(f.footprint.y % 2720, 0, "whole rows");
    // clk, a[0..16], b[0..16], y[0..16]: every port bit has a pin on an edge.
    assert_eq!(f.pins.len(), 1 + 16 * 3);
    for p in &f.pins {
        let on = p.at.x == 0 || p.at.x == f.footprint.x || p.at.y == 0 || p.at.y == f.footprint.y;
        assert!(
            on,
            "{} {:?} is off the edge of {:?}",
            p.name, p.at, f.footprint
        );
        assert!(p.at.x >= 0 && p.at.x <= f.footprint.x && p.at.y >= 0 && p.at.y <= f.footprint.y);
    }
    assert!(f.pin("a", Some(3)).is_some() && f.pin("clk", None).is_some());
    assert!(f.pin("a", None).is_none());
}

/// The frames of the design of `c`.
fn frames_of(c: &Ctx, k: &WireTrialKnobs) -> BlockFrames {
    let (m, f, _) = frame_of(c, k);
    BlockFrames::from([(m, f)])
}

fn placed(c: &mut Ctx, threads: usize) -> sc_opt::trial::TrialPlacement {
    let k = WireTrialKnobs::from_values(&c.env.knobs).unwrap();
    let frames = frames_of(c, &k);
    let snap = c.db.snapshot();
    run_at(threads, || {
        trial_placement_blocks(&snap, &k, &mut c.env, &frames).unwrap()
    })
    .unwrap()
}

fn block_insts(c: &Ctx) -> Vec<InstId> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .filter(|&i| {
            *d.insts.alive.get(i) && matches!(*d.insts.master.get(i), MasterRef::Module(_))
        })
        .map(InstId::new)
        .collect()
}

#[test]
fn two_instances_of_a_block_are_two_legal_footprints_at_any_thread_count() {
    let mut c = blocks_ctx(2);
    let k = WireTrialKnobs::from_values(&c.env.knobs).unwrap();
    let frames = frames_of(&c, &k);
    let f = frames.values().next().unwrap().clone();
    let insts = block_insts(&c);
    assert_eq!(insts.len(), 2);
    let t1 = placed(&mut c, 1);
    let t8 = placed(&mut c, 8);
    assert_eq!(t1.overlay.inst_places(), t8.overlay.inst_places());
    assert_eq!(t1.overlay.block_pins(), t8.overlay.block_pins());
    assert_eq!(t1.overlay.die(), t8.overlay.die());
    let core = t1.overlay.core();
    let row_h = 2720;
    let row0 = t1.overlay.rows()[0].origin;
    let mut boxes = Vec::new();
    for &i in &insts {
        let p = t1
            .overlay
            .inst_place(i)
            .expect("a block instance is placed");
        let (w, h) = if craft_core::geom::sideways(p.orient) {
            (f.footprint.y, f.footprint.x)
        } else {
            (f.footprint.x, f.footprint.y)
        };
        assert!(
            p.at.x >= core.lo.x
                && p.at.y >= core.lo.y
                && p.at.x + w <= core.hi.x
                && p.at.y + h <= core.hi.y,
            "{:?} + {w} by {h} outside {core:?}",
            p.at
        );
        assert_eq!((p.at.y - row0.y) % row_h, 0, "on a row");
        assert_eq!((p.at.x - row0.x) % 460, 0, "on a site");
        boxes.push((p.at.x, p.at.y, p.at.x + w, p.at.y + h));
    }
    let (a, b) = (boxes[0], boxes[1]);
    assert!(
        a.2 <= b.0 || b.2 <= a.0 || a.3 <= b.1 || b.3 <= a.1,
        "the footprints overlap: {a:?} {b:?}"
    );
    // The core holds the cells of the top and the two footprints at the utilisation.
    let core_area = i128::from(core.hi.x - core.lo.x) * i128::from(core.hi.y - core.lo.y);
    let foot = i128::from(f.footprint.x) * i128::from(f.footprint.y);
    assert!(
        core_area >= 2 * foot,
        "{core_area} for two footprints of {foot}"
    );
}

#[test]
fn the_pins_of_the_overlay_are_set_and_a_placed_timer_reads_them() {
    let mut c = blocks_ctx(2);
    let t = placed(&mut c, 1);
    let snap = c.db.snapshot();
    let d = &snap.design;
    let insts = block_insts(&c);
    let pins: Vec<_> = insts.iter().flat_map(|&i| d.pins_of(i)).collect();
    assert_eq!(t.overlay.block_pins().len(), pins.len());
    // Every pin is on the edge of the footprint of its instance.
    let k = WireTrialKnobs::from_values(&c.env.knobs).unwrap();
    let frames = frames_of(&c, &k);
    let f = frames.values().next().unwrap();
    for &i in &insts {
        let p = t.overlay.inst_place(i).unwrap();
        let (w, h) = if craft_core::geom::sideways(p.orient) {
            (f.footprint.y, f.footprint.x)
        } else {
            (f.footprint.x, f.footprint.y)
        };
        for pin in d.pins_of(i) {
            let at = craft_db::PlacementView::block_pin(&t.overlay, pin).expect("a place");
            let (dx, dy) = (at.x - p.at.x, at.y - p.at.y);
            assert!(
                (0..=w).contains(&dx) && (0..=h).contains(&dy),
                "{at:?} off {p:?}"
            );
            assert!(
                dx == 0 || dx == w || dy == 0 || dy == h,
                "{at:?} not on the edge of {p:?}"
            );
        }
    }
    // The steiner timer with cut blocks takes the overlay and has a place for every cut pin;
    // the committed placement has none (TIM0832).
    let knobs = TimingKnobs {
        wire: "steiner".to_owned(),
        ..TimingKnobs::default()
    };
    let job = Job::new(None);
    // The times of the top read at its cut pins, lumped: the seeds the placed timer is built with.
    let lumped = TimingKnobs {
        wire: "none".to_owned(),
        ..TimingKnobs::default()
    };
    let (mut cut, _) = Timer::new_cut_blocks(&snap, &lumped, &WireKnobs::default(), &job).unwrap();
    cut.update(&job).unwrap();
    let (b, _) = cut.cut_boundary(Scenario(0)).unwrap();
    let boundary: Arc<Boundary> = Arc::new(b);
    let seeding = || (true, Seeding::Blocks(Arc::clone(&boundary)));
    let (timer, _) = Timer::new_seeded(
        &snap,
        &knobs,
        &WireKnobs::default(),
        &t.overlay,
        seeding(),
        &job,
    )
    .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    for &pin in &pins {
        let cut = timer
            .cut_pin(Scenario(0), pin, &t.overlay)
            .expect("a cut pin");
        assert!(cut.at.is_some());
    }
    let e = Timer::new_seeded(
        &snap,
        &knobs,
        &WireKnobs::default(),
        &craft_db::DesignPlacement::new(&snap),
        seeding(),
        &job,
    )
    .err()
    .unwrap();
    assert_eq!(e.code().as_str(), "TIM0832", "{}", e.message);
}

#[test]
fn a_design_with_no_block_gives_the_plain_trial() {
    let reg = registry();
    let mut c = ctx_of(&reg, &[], design(1, 0));
    read_sdc(&reg, &mut c, &sdc_equal(""));
    steps(&reg, &mut c, &["lower", "map"]);
    trial_knobs(&mut c);
    let k = WireTrialKnobs::from_values(&c.env.knobs).unwrap();
    let snap = c.db.snapshot();
    let plain = trial_placement(&snap, &k, &mut c.env).unwrap();
    let with = trial_placement_blocks(&snap, &k, &mut c.env, &BlockFrames::new()).unwrap();
    assert_eq!(plain.overlay.inst_places(), with.overlay.inst_places());
    assert_eq!(plain.overlay.die(), with.overlay.die());
    assert_eq!(plain.overlay.rows(), with.overlay.rows());
    assert_eq!(plain.overlay.io(), with.overlay.io());
    assert!(with.overlay.block_pins().is_empty());
    assert_eq!(plain.hpwl_dbu.to_bits(), with.hpwl_dbu.to_bits());
    assert_eq!(plain.iters, with.iters);
}
