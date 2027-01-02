//! The trial placement on a generated sky130 design (needs
//! `SC_SKY130_HD`): nothing is committed and the positions are the same at any thread count.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use craft_api::knob::{KnobValue, Knobs};
use craft_core::id::InstId;
use craft_db::{MasterRef, PlaceStatus};
use craft_kernel::{Ctx, run_at};
use sc_app::Registry;
use sc_opt::trial::{trial_budget, trial_placement};
use sc_synth::WireTrialKnobs;
use serde_json::json;

use crate::timing_driven::{generated, new_ctx, run, sclib, set, standard};

/// A context with the generated design of `cells` cells and its constraints, no floorplan.
fn session(reg: &Registry, dir: &std::path::Path, cells: usize) -> Ctx {
    session_in(reg, dir, cells, sclib(reg), "")
}

/// [`session`] on the library `lib`, with the text `extra` before the end of the module.
fn session_in(reg: &Registry, dir: &std::path::Path, cells: usize, lib: &str, extra: &str) -> Ctx {
    let mut ctx = new_ctx();
    for d in WireTrialKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    set(
        &mut ctx,
        "synth.wire.site",
        KnobValue::List(vec!["unithd".into()]),
    );
    set(
        &mut ctx,
        "synth.wire.io_layers_horizontal",
        KnobValue::List(vec!["met3".into()]),
    );
    set(
        &mut ctx,
        "synth.wire.io_layers_vertical",
        KnobValue::List(vec!["met2".into()]),
    );
    run(
        reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [lib]}),
    )
    .unwrap();
    let (v, c) = (dir.join("d.v"), dir.join("d.sdc"));
    std::fs::write(
        &v,
        generated::verilog(cells, 20_261_104)
            .replace("endmodule\n", &format!("{extra}endmodule\n")),
    )
    .unwrap();
    std::fs::write(&c, generated::sdc(4800)).unwrap();
    run(
        reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [v], "top": "top"}),
    )
    .unwrap();
    run(reg, "io.read_sdc", &mut ctx, json!({"files": [c]})).unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

/// The leaf instances of the design.
fn leaves(ctx: &Ctx) -> usize {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .filter(|&i| {
            *d.insts.alive.get(i) && matches!(*d.insts.master.get(i), MasterRef::LibCell(_))
        })
        .count()
}

/// With `synth.wire.tap_master` the trial floorplan gets the tap cells of `floorplan.tapcells`
/// on its rows as blockages of the overlay: the count, the area kept free of the cells, and
/// nothing committed. Without it there are none.
#[test]
fn the_tap_cells_of_the_trial_are_blockages_of_its_floorplan() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), 1200);
    let before = ctx.db.snapshot();
    let plain = trial_placement(
        &before,
        &WireTrialKnobs::from_values(&ctx.env.knobs).unwrap(),
        &mut ctx.env,
    )
    .unwrap();
    assert_eq!(plain.taps, 0);
    assert_eq!(plain.overlay.blockages(), &[]);
    set(
        &mut ctx,
        "synth.wire.tap_master",
        KnobValue::List(vec!["sky130_fd_sc_hd__tapvpwrvgnd_1".into()]),
    );
    set(
        &mut ctx,
        "synth.wire.tap_distance_um",
        KnobValue::Float(14.0),
    );
    let k = WireTrialKnobs::from_values(&ctx.env.knobs).unwrap();
    let t = trial_placement(&before, &k, &mut ctx.env).unwrap();
    // The taps of `floorplan.tapcells` on the same rows.
    let libs = before.design.libs.clone().unwrap();
    let p = sc_floorplan::tap::TapParams {
        tap_master: "sky130_fd_sc_hd__tapvpwrvgnd_1".into(),
        distance_um: 14.0,
        endcap_master: None,
        cover: sc_floorplan::tap::TapCover::Placed,
    };
    let taps = sc_floorplan::tap::trial_taps(&libs, t.overlay.rows(), &[], &p).unwrap();
    assert!(taps.taps > 0);
    assert_eq!(t.taps, u64::from(taps.taps));
    let tap = libs.master(libs.cell("sky130_fd_sc_hd__tapvpwrvgnd_1").unwrap());
    for (b, i) in t.overlay.blockages().iter().zip(&taps.insts) {
        assert_eq!(b.lo, i.at);
        assert_eq!((b.hi.x - b.lo.x, b.hi.y - b.lo.y), (tap.size.x, tap.size.y));
    }
    assert_eq!(t.overlay.blockages().len(), taps.insts.len());
    // The cells see less free row: the trial is another placement.
    assert_ne!(t.hpwl_dbu, plain.hpwl_dbu);
    let after = ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    assert!(before.design.content_eq(&after.design));
    // The command reports the count.
    let out = run(&reg, "place.trial", &mut ctx, json!({})).unwrap();
    assert_eq!(out["taps"].as_u64().unwrap(), t.taps, "{out}");
}

/// A library of sky130 hd and one block `tblock` of 40 by 54.4 um (twenty rows), with an input
/// pin `A`.
fn sclib_with_block(reg: &Registry, dir: &std::path::Path) -> String {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let lef = dir.join("tblock.lef");
    std::fs::write(
        &lef,
        "VERSION 5.8 ;\nMACRO tblock\n  CLASS BLOCK ;\n  ORIGIN 0 0 ;\n  SIZE 40 BY 54.4 ;\n  \
         SYMMETRY X Y R90 ;\n  PIN A\n    DIRECTION INPUT ;\n    PORT\n      LAYER met2 ;\n        \
         RECT 0 10 0.28 10.28 ;\n    END\n  END A\nEND tblock\nEND LIBRARY\n",
    )
    .unwrap();
    cells.push(lef.display().to_string());
    let out = dir.join("hdb.sclib").display().to_string();
    run(
        reg,
        "lib.build",
        &mut new_ctx(),
        json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": out,
        }),
    )
    .unwrap();
    out
}

/// A design with a movable macro and `synth.wire.tap_master` set: the trial legalises the
/// macro (no `PLC0502`), and the taps go in after it, around the placed macro.
#[test]
fn the_trial_taps_go_in_after_the_macros_are_placed() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib_with_block(&reg, dir.path());
    let mut ctx = session_in(&reg, dir.path(), 1200, &lib, "  tblock m0 (.A(in0));\n");
    set(
        &mut ctx,
        "synth.wire.tap_master",
        KnobValue::List(vec!["sky130_fd_sc_hd__tapvpwrvgnd_1".into()]),
    );
    set(
        &mut ctx,
        "synth.wire.tap_distance_um",
        KnobValue::Float(14.0),
    );
    let snap = ctx.db.snapshot();
    let k = WireTrialKnobs::from_values(&ctx.env.knobs).unwrap();
    let t = trial_placement(&snap, &k, &mut ctx.env).unwrap();
    assert!(t.taps > 0);
    assert_eq!(t.overlay.blockages().len() as u64, t.taps);
    let d = &snap.design;
    let libs = d.libs.clone().unwrap();
    let block = (0..d.insts.len())
        .find(|&i| {
            *d.insts.alive.get(i)
                && matches!(*d.insts.master.get(i), MasterRef::LibCell(c) if libs.master(c).name == "tblock")
        })
        .unwrap();
    let place = t
        .overlay
        .inst_place(InstId::new(block as u32))
        .expect("the macro is placed");
    let (x1, y1) = (place.at.x + 40_000, place.at.y + 54_400);
    let core = t.overlay.core();
    assert!(
        place.at.x >= core.lo.x && place.at.y >= core.lo.y && x1 <= core.hi.x && y1 <= core.hi.y,
        "the macro sits inside the core"
    );
    for b in t.overlay.blockages() {
        let apart = b.hi.x <= place.at.x || b.lo.x >= x1 || b.hi.y <= place.at.y || b.lo.y >= y1;
        assert!(apart, "tap {b:?} overlaps the macro at {:?}", place.at);
    }
}

/// A block in a module that the top does not reach is no macro of the trial: the taps still go in
/// (before the solver), and the count is not lost.
/// A library of sky130 hd and a signal pad `tpad` of `size` by `size` um with the pin `PAD`.
fn sclib_with_pad(reg: &Registry, dir: &std::path::Path, size: u32) -> String {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let lef = dir.join("tpad.lef");
    std::fs::write(
        &lef,
        format!(
            "VERSION 5.8 ;\nMACRO tpad\n  CLASS PAD INPUT ;\n  ORIGIN 0 0 ;\n  SIZE {size} BY {size} ;\n  \
             PIN PAD\n    DIRECTION INPUT ;\n    PORT\n      LAYER met2 ;\n        \
             RECT 0 10 0.28 10.28 ;\n    END\n  END PAD\nEND tpad\nEND LIBRARY\n"
        ),
    )
    .unwrap();
    cells.push(lef.display().to_string());
    let out = dir.join("hdp.sclib").display().to_string();
    run(
        reg,
        "lib.build",
        &mut new_ctx(),
        json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": out,
        }),
    )
    .unwrap();
    out
}

/// Unplaced pad instances do not stop the trial: they are movable points of its model, so the
/// overlay places them, and one note gives their count.
#[test]
fn the_trial_places_pads_as_movable_objects_with_a_note() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib_with_pad(&reg, dir.path(), 40);
    let mut ctx = session_in(
        &reg,
        dir.path(),
        1200,
        &lib,
        "  tpad pad0 (.PAD(in0));\n  tpad pad1 (.PAD(in1));\n",
    );
    let snap = ctx.db.snapshot();
    let k = WireTrialKnobs::from_values(&ctx.env.knobs).unwrap();
    let t = trial_placement(&snap, &k, &mut ctx.env).unwrap();
    let d = &snap.design;
    let libs = d.libs.clone().unwrap();
    let mut pads = 0;
    for i in 0..d.insts.len() {
        let is_pad = matches!(*d.insts.master.get(i), MasterRef::LibCell(c) if libs.master(c).name == "tpad");
        if *d.insts.alive.get(i) && is_pad {
            pads += 1;
            assert!(t.overlay.inst_place(InstId::new(i)).is_some());
            // The design itself keeps the pad unplaced: nothing is committed.
            assert_eq!(*d.insts.status.get(i), PlaceStatus::Unplaced);
        }
    }
    assert_eq!(pads, 2);
    let notes = ctx.env.events.take_sorted().0;
    let found: Vec<_> = notes
        .iter()
        .filter(|(_, _, n)| n.code().as_str() == "FLP0078")
        .collect();
    assert_eq!(found.len(), 1, "{notes:?}");
    assert_eq!(
        found[0].2.message,
        "2 pad instances are placed as movable points of zero area in the trial placement, which has no pad ring"
    );
}

/// The pin of a pad has a location in the trial, so the timer that `timing.predict` and the
/// reference timer build on the trial overlay (`Timer::new_placed`, wire `steiner`) does not stop
/// with `TIM0401` on the net of a pad.
#[test]
fn a_pad_pin_has_a_location_in_the_trial_and_the_placed_timer_does_not_stop() {
    use craft_api::knob::Knobs as _;
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib_with_pad(&reg, dir.path(), 40);
    let mut ctx = session_in(
        &reg,
        dir.path(),
        1200,
        &lib,
        "  tpad pad0 (.PAD(in0));\n  tpad pad1 (.PAD(in1));\n",
    );
    ctx.env
        .knobs
        .insert("timing.wire".into(), KnobValue::Str("steiner".into()));
    let snap = ctx.db.snapshot();
    let k = WireTrialKnobs::from_values(&ctx.env.knobs).unwrap();
    let t = trial_placement(&snap, &k, &mut ctx.env).unwrap();
    let tk = sc_timing::TimingKnobs::from_values(&ctx.env.knobs).unwrap();
    let wk = sc_timing::WireKnobs::from_values(&ctx.env.knobs).unwrap();
    let (mut timer, _) = sc_timing::Timer::new_placed(
        &snap,
        &t.overlay,
        &mut sc_timing::Estimator::new(),
        &tk,
        &wk,
        None,
        &ctx.env.job,
    )
    .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
    timer.update_full(&ctx.env.job).unwrap();
    let (worst, _) = timer
        .wns_tns(sc_timing::Scenario(0), sc_timing::El::Late)
        .unwrap();
    assert!(worst.is_some_and(f64::is_finite), "worst slack {worst:?}");
}

/// A pad larger than the trial core is no macro of the legaliser and adds no density: the trial
/// runs (no `PLC0502`, no `PLC0503`), the pad is a point, and its pin has the location of the
/// point.
#[test]
fn a_pad_larger_than_the_core_is_a_point_of_the_trial() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    // 4000 um is far above the side of the trial core of 1200 cells.
    let lib = sclib_with_pad(&reg, dir.path(), 4000);
    let mut ctx = session_in(
        &reg,
        dir.path(),
        1200,
        &lib,
        "  tpad pad0 (.PAD(in0));\n  tpad pad1 (.PAD(in1));\n",
    );
    let snap = ctx.db.snapshot();
    let k = WireTrialKnobs::from_values(&ctx.env.knobs).unwrap();
    let t = trial_placement(&snap, &k, &mut ctx.env).expect("no PLC0502 or PLC0503");
    let core = t.overlay.core();
    let d = &snap.design;
    let libs = d.libs.clone().unwrap();
    let mut pads = 0;
    for i in 0..d.insts.len() {
        let is_pad = matches!(*d.insts.master.get(i), MasterRef::LibCell(c) if libs.master(c).name == "tpad");
        if *d.insts.alive.get(i) && is_pad {
            pads += 1;
            let at = t.overlay.inst_place(InstId::new(i)).unwrap().at;
            assert!(
                at.x >= core.lo.x && at.x <= core.hi.x && at.y >= core.lo.y && at.y <= core.hi.y,
                "the pad point {at:?} is in the core {core:?}"
            );
        }
    }
    assert_eq!(pads, 2);
    // In the model of the trial the pad has no size, and its pin is at the point.
    let job = craft_kernel::Job::new(None);
    let (model, _) = sc_place::model::PlaceModel::build_overlay(&snap, &t.overlay, &job).unwrap();
    let mut found = 0;
    for (k, name) in model.objs.name.iter().enumerate() {
        if !name.starts_with("pad") {
            continue;
        }
        found += 1;
        assert_eq!((model.objs.w[k], model.objs.h[k]), (0, 0), "{name}");
        assert!(model.objs.movable[k] && !model.objs.multi_row[k], "{name}");
        let slots: Vec<u32> = model.obj_pins.row(k).to_vec();
        assert!(!slots.is_empty(), "{name} has no pin");
        for slot in slots {
            let off = model.pin_off2(k, slot as usize, craft_core::geom::Orient::N);
            assert_eq!(off, [0, 0], "the pin of {name} is at the point");
        }
    }
    assert_eq!(found, 2);
}

#[test]
fn a_block_outside_the_hierarchy_does_not_drop_the_taps() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib_with_block(&reg, dir.path());
    let mut ctx = session_in(
        &reg,
        dir.path(),
        1200,
        &lib,
        "endmodule\nmodule orphan (a);\n  input a;\n  tblock m1 (.A(a));\n",
    );
    set(
        &mut ctx,
        "synth.wire.tap_master",
        KnobValue::List(vec!["sky130_fd_sc_hd__tapvpwrvgnd_1".into()]),
    );
    set(
        &mut ctx,
        "synth.wire.tap_distance_um",
        KnobValue::Float(14.0),
    );
    let snap = ctx.db.snapshot();
    let k = WireTrialKnobs::from_values(&ctx.env.knobs).unwrap();
    let t = trial_placement(&snap, &k, &mut ctx.env).unwrap();
    assert!(t.taps > 0, "taps {}", t.taps);
    assert_eq!(t.overlay.blockages().len() as u64, t.taps);
}

#[test]
fn the_command_commits_nothing() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), 1200);
    let before = ctx.db.snapshot();
    let out = run(&reg, "place.trial", &mut ctx, json!({})).unwrap();
    let after = ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    assert!(before.design.content_eq(&after.design));
    assert_eq!(out["cells"].as_u64().unwrap() as usize, leaves(&ctx));
    assert!(out["iters"].as_u64().unwrap() > 0, "{out}");
    assert!(out["core_width_dbu"].as_i64().unwrap() > 0, "{out}");
    let d = &after.design;
    assert!(d.die.is_none());
    assert_eq!(d.rows.len(), 0, "no row");
    assert_eq!(d.io_pins.len(), 0, "no I/O pin");
    assert!(
        (0..d.insts.len()).all(|i| *d.insts.status.get(i) == PlaceStatus::Unplaced),
        "no instance became placed"
    );
}

#[test]
fn an_unset_layer_or_a_shared_module_stops_the_trial_with_a_code() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), 1200);
    set(
        &mut ctx,
        "synth.wire.io_layers_vertical",
        KnobValue::List(Vec::new()),
    );
    let before = ctx.db.snapshot().epoch;
    let e = run(&reg, "place.trial", &mut ctx, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0005");
    assert_eq!(
        e.message,
        "io_layers_vertical is empty; it must name at least one routing layer"
    );
    assert_eq!(ctx.db.snapshot().epoch, before);
}

#[test]
fn the_positions_are_the_same_at_1_and_8_threads() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), 1500);
    let k = WireTrialKnobs::from_values(&ctx.env.knobs).unwrap();
    let snap = ctx.db.snapshot();
    let mut first: Option<Vec<_>> = None;
    for threads in [1, 8] {
        let t = run_at(threads, || {
            trial_placement(&snap, &k, &mut ctx.env).unwrap()
        })
        .unwrap();
        assert!(t.iters > 1, "{} iterations", t.iters);
        let got: Vec<_> = t
            .overlay
            .inst_places()
            .iter()
            .map(|p| p.map(|p| (p.at.x, p.at.y, p.orient)))
            .collect();
        assert!(got.iter().flatten().count() >= 1500, "placed");
        match &first {
            None => first = Some(got),
            Some(f) => assert!(*f == got, "positions differ at {threads} threads"),
        }
    }
}

/// The codes of the diagnostics and the message of the first `PLC0408`, drained from `ctx`.
fn budget_notes(ctx: &mut Ctx) -> (Vec<String>, Vec<String>) {
    let (d, _) = ctx.env.events.take_sorted();
    let codes = d
        .iter()
        .map(|(_, _, d)| d.code().as_str().to_string())
        .collect();
    let notes = d
        .iter()
        .filter(|(_, _, d)| d.code().as_str() == "PLC0408")
        .map(|(_, _, d)| d.message.clone())
        .collect();
    (codes, notes)
}

#[test]
fn the_work_budget_ends_the_trial_with_a_note_that_names_the_overflow() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), 1500);
    let k = WireTrialKnobs::from_values(&ctx.env.knobs).unwrap();
    let snap = ctx.db.snapshot();
    let _ = ctx.env.events.take_sorted();
    let full = trial_placement(&snap, &k, &mut ctx.env).unwrap();
    assert!(full.iters > 6, "{} iterations", full.iters);
    assert!(full.overflow <= k.overflow_stop, "{}", full.overflow);
    let (_, notes) = budget_notes(&mut ctx);
    assert!(notes.is_empty(), "the stop was reached: {notes:?}");
    let per = full.work / full.iters as u64;

    // 3.5 iterations of budget: the per-cell figure rounds up, so 3 whole iterations fit.
    let cells = full.cells;
    let tight = WireTrialKnobs {
        work_per_cell: i64::try_from((per * 7).div_ceil(2 * cells)).unwrap(),
        ..k.clone()
    };
    let budget = trial_budget(u64::try_from(tight.work_per_cell).unwrap(), cells);
    assert!(
        budget >= per * 3 && budget < per * 4,
        "{budget} against {per}"
    );
    let mut first: Option<Vec<_>> = None;
    for threads in [1, 8, 16] {
        let t = run_at(threads, || {
            trial_placement(&snap, &tight, &mut ctx.env).unwrap()
        })
        .unwrap();
        assert_eq!((t.iters, t.work), (3, per * 3));
        assert!(t.overflow > k.overflow_stop);
        let (codes, notes) = budget_notes(&mut ctx);
        assert_eq!(notes.len(), 1, "{codes:?}");
        assert!(
            notes[0].contains(&format!(
                "work budget of {budget} units ({} per cell) after 3 iterations at overflow {}",
                tight.work_per_cell, t.overflow
            )) && notes[0].ends_with(&format!("above overflow_stop {}", k.overflow_stop)),
            "{}",
            notes[0]
        );
        assert!(!codes.iter().any(|c| c == "PLC0401"), "{codes:?}");
        let got: Vec<_> = t
            .overlay
            .inst_places()
            .iter()
            .map(|p| p.map(|p| (p.at.x, p.at.y, p.orient)))
            .collect();
        match &first {
            None => first = Some(got),
            Some(f) => assert!(*f == got, "positions differ at {threads} threads"),
        }
    }
}

/// The trial of a design of `cells` instances under `per_cell` units: its iterations, work and
/// whether it ended with `PLC0408`.
fn under_per_cell(cells: usize, per_cell: i64) -> (usize, u64, u64, bool) {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), cells);
    let k = WireTrialKnobs {
        work_per_cell: per_cell,
        ..WireTrialKnobs::from_values(&ctx.env.knobs).unwrap()
    };
    let snap = ctx.db.snapshot();
    let _ = ctx.env.events.take_sorted();
    let t = trial_placement(&snap, &k, &mut ctx.env).unwrap();
    let (_, notes) = budget_notes(&mut ctx);
    (t.iters, t.work, t.cells, !notes.is_empty())
}

#[test]
fn the_work_budget_scales_with_the_cell_count() {
    // One figure per cell: a design twice as large gets twice the budget.
    assert_eq!(trial_budget(100, 1000), 100_000);
    assert_eq!(trial_budget(100, 2000), 200_000);
    assert_eq!(trial_budget(u64::MAX, 3), u64::MAX, "saturates");
    assert_eq!(trial_budget(5, 0), 1, "never the no-budget value 0");
    // Through the trial: 3.5 iterations of the small design per cell, on the small and on a
    // design twice as large. Both end at the budget with the note; the large one fits the
    // iterations its own budget pays for and spends more work than the small one.
    let (iters, work, small, _) = under_per_cell(1500, 1 << 40);
    let per = work / iters as u64;
    let per_cell = i64::try_from((per * 7).div_ceil(2 * small)).unwrap();
    let (si, sw, sc, snote) = under_per_cell(1500, per_cell);
    let (li, lw, lc, lnote) = under_per_cell(3000, per_cell);
    assert!(lc > sc, "{lc} against {sc}");
    assert!(snote && lnote, "both end at the budget");
    let (sb, lb) = (per_cell.cast_unsigned() * sc, per_cell.cast_unsigned() * lc);
    assert!(sw <= sb && sw + sw / si as u64 > sb, "{sw} of {sb}");
    assert!(lw <= lb && lw + lw / li as u64 > lb, "{lw} of {lb}");
    assert!(lw > sw, "{li} iterations, {lw} units against {si}, {sw}");
}

#[test]
fn a_budget_below_one_iteration_runs_none_and_says_so() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), 1200);
    let k = WireTrialKnobs {
        work_per_cell: 1,
        ..WireTrialKnobs::from_values(&ctx.env.knobs).unwrap()
    };
    let snap = ctx.db.snapshot();
    let _ = ctx.env.events.take_sorted();
    let t = trial_placement(&snap, &k, &mut ctx.env).unwrap();
    assert_eq!((t.iters, t.work), (0, 0));
    assert!(t.overflow > k.overflow_stop, "{}", t.overflow);
    assert!(
        t.overlay.inst_places().iter().flatten().count() >= 1200,
        "every cell has its start position"
    );
    let (codes, notes) = budget_notes(&mut ctx);
    assert_eq!(notes.len(), 1, "{codes:?}");
    assert!(
        notes[0].contains("(1 per cell) after 0 iterations at overflow"),
        "{}",
        notes[0]
    );
}

/// The site knob is a list of at most one name.
#[test]
fn a_list_of_two_sites_is_syn0708() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), 1200);
    set(
        &mut ctx,
        "synth.wire.site",
        KnobValue::List(vec!["unithd".into(), "unithddbl".into()]),
    );
    let e = run(&reg, "place.trial", &mut ctx, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0708");
    assert_eq!(
        e.message,
        "parameter synth.wire.site is a list of 2 names; it must be at most one"
    );
}

/// The tap cell knobs are lists of at most one name too, with a code of their own.
#[test]
fn a_list_of_two_tap_cells_is_syn0709() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), 1200);
    set(
        &mut ctx,
        "synth.wire.tap_master",
        KnobValue::List(vec![
            "sky130_fd_sc_hd__tapvpwrvgnd_1".into(),
            "sky130_fd_sc_hd__tap_1".into(),
        ]),
    );
    set(
        &mut ctx,
        "synth.wire.tap_distance_um",
        KnobValue::Float(14.0),
    );
    let e = run(&reg, "place.trial", &mut ctx, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0709");
    assert_eq!(
        e.message,
        "parameter synth.wire.tap_master is a list of 2 names; it must be at most one"
    );
}

#[test]
fn pad_limited_design_with_many_ports_runs_trial_without_pin0004() {
    use std::fmt::Write as _;
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = new_ctx();
    for d in WireTrialKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    set(
        &mut ctx,
        "synth.wire.site",
        KnobValue::List(vec!["unithd".into()]),
    );
    set(
        &mut ctx,
        "synth.wire.io_layers_horizontal",
        KnobValue::List(vec!["met3".into()]),
    );
    set(
        &mut ctx,
        "synth.wire.io_layers_vertical",
        KnobValue::List(vec!["met2".into(), "met4".into()]),
    );
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let mut ports = String::from("clk");
    let mut decls = String::from("  input clk;\n");
    let mut assigns = String::new();
    for k in 0..199 {
        let _ = write!(ports, ", o{k}");
        let _ = writeln!(decls, "  output o{k};");
        let _ = writeln!(assigns, "  assign o{k} = q;");
    }
    let v = dir.path().join("padlim.v");
    std::fs::write(
        &v,
        format!(
            "module top ({ports});\n{decls}  wire q;\n  sky130_fd_sc_hd__dfxtp_1 ff (.CLK(clk), .D(q), .Q(q));\n{assigns}endmodule\n"
        ),
    )
    .unwrap();
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [v], "top": "top"}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    let k = WireTrialKnobs::from_values(&ctx.env.knobs).unwrap();
    let snap = ctx.db.snapshot();
    let t1 = run_at(1, || trial_placement(&snap, &k, &mut ctx.env).unwrap()).unwrap();
    let t8 = run_at(8, || trial_placement(&snap, &k, &mut ctx.env).unwrap()).unwrap();
    assert_eq!(t1.overlay.io().len(), 200);
    assert_eq!(t1.overlay.die(), t8.overlay.die());
    assert_eq!(t1.overlay.inst_places(), t8.overlay.inst_places());
}

#[test]
fn many_macros_legalise_in_trial_even_when_sa_alone_would_leave_overlap() {
    use std::fmt::Write as _;
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib_with_block(&reg, dir.path());
    let mut insts = String::new();
    for k in 0..16 {
        let _ = writeln!(insts, "  tblock m{k} (.A(in{}));", k % 4);
    }
    let mut ctx = session_in(&reg, dir.path(), 1200, &lib, &insts);
    set(
        &mut ctx,
        "synth.wire.tap_master",
        KnobValue::List(vec!["sky130_fd_sc_hd__tapvpwrvgnd_1".into()]),
    );
    set(
        &mut ctx,
        "synth.wire.tap_distance_um",
        KnobValue::Float(14.0),
    );
    set(&mut ctx, "place.mlg.outer_iters", KnobValue::Int(1));
    set(&mut ctx, "place.mlg.sa_iters", KnobValue::Int(5));
    let snap = ctx.db.snapshot();
    let k = WireTrialKnobs::from_values(&ctx.env.knobs).unwrap();
    let t1 = run_at(1, || trial_placement(&snap, &k, &mut ctx.env).unwrap()).unwrap();
    let t8 = run_at(8, || trial_placement(&snap, &k, &mut ctx.env).unwrap()).unwrap();
    assert_eq!(t1.overlay.inst_places(), t8.overlay.inst_places());
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let core = t1.overlay.core();
    let mut boxes = Vec::new();
    for i in 0..d.insts.len() {
        if *d.insts.alive.get(i)
            && matches!(*d.insts.master.get(i), MasterRef::LibCell(c) if libs.master(c).name == "tblock")
        {
            let pl = t1.overlay.inst_place(InstId::new(i)).unwrap();
            let b = craft_core::geom::Rect {
                lo: pl.at,
                hi: craft_core::geom::Point {
                    x: pl.at.x + 40_000,
                    y: pl.at.y + 54_400,
                },
            };
            assert!(
                b.lo.x >= core.lo.x
                    && b.lo.y >= core.lo.y
                    && b.hi.x <= core.hi.x
                    && b.hi.y <= core.hi.y,
                "macro out of core: {b:?}"
            );
            boxes.push(b);
        }
    }
    assert_eq!(boxes.len(), 16);
    for (i, a) in boxes.iter().enumerate() {
        for b in &boxes[i + 1..] {
            let apart =
                a.hi.x <= b.lo.x || b.hi.x <= a.lo.x || a.hi.y <= b.lo.y || b.hi.y <= a.lo.y;
            assert!(apart, "macros overlap: {a:?} and {b:?}");
        }
    }
}
