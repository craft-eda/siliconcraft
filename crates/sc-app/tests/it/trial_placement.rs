//! The trial placement and the wire model `trial` on a generated sky130 design (needs
//! `SC_SKY130_HD`): nothing is committed, the positions are the same at any thread count, the
//! timer times the nets on the trial, and a refresh puts a new instance at its driver.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use std::sync::Arc;

use sc_api::knob::{KnobValue, Knobs};
use sc_app::Registry;
use sc_core::geom::Orient;
use sc_core::id::InstId;
use sc_db::{MasterRef, PlaceStatus};
use sc_kernel::{Ctx, run_at};
use sc_opt::provider::{NetlistTiming, ProviderOpts};
use sc_opt::trial::{trial_budget, trial_placement};
use sc_synth::codes::{SYN0705, SYN0706, SYN0707};
use sc_synth::{DelayMode, LitNets, NoWire, TimingProvider as _, TrialWire, WireTrialKnobs};
use sc_timing::{El, Scenario, TimingKnobs, VertexId, WireKnobs};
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
    let hd = sc_testdata::sky130_hd();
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
    let hd = sc_testdata::sky130_hd();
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
    let job = sc_kernel::Job::new(None);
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
            let off = model.pin_off2(k, slot as usize, sc_core::geom::Orient::N);
            assert_eq!(off, [0, 0], "the pin of {name} is at the point");
        }
    }
    assert_eq!(found, 2);
    let mut trial = provider(&mut ctx, true, 0.1);
    let (worst, _) = slacks(&mut trial);
    assert!(worst.is_finite(), "worst slack {worst}");
}

/// The pin of a pad has a location in the trial, so the timer of the trial wire model does not
/// stop with `TIM0401` on the net of a pad.
#[test]
fn a_pad_pin_has_a_location_in_the_trial_and_the_timer_does_not_stop() {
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
    let mut trial = provider(&mut ctx, true, 0.1);
    let (worst, _) = slacks(&mut trial);
    assert!(worst.is_finite(), "worst slack {worst}");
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

/// A provider on the design under `wire`, with the trial for a placed model.
fn provider(ctx: &mut Ctx, trial: bool, share: f64) -> NetlistTiming {
    let snap = ctx.db.snapshot();
    let tk = TimingKnobs::from_values(&ctx.env.knobs).unwrap();
    let wk = WireKnobs::from_values(&ctx.env.knobs).unwrap();
    let k = WireTrialKnobs::from_values(&ctx.env.knobs).unwrap();
    let opts = ProviderOpts {
        delay: DelayMode::Nldm,
    };
    if trial {
        let t = trial_placement(&snap, &k, &mut ctx.env).unwrap();
        NetlistTiming::new_placed(
            &snap,
            &tk,
            &wk,
            None,
            opts,
            Box::new(TrialWire),
            LitNets::default(),
            Some((Arc::new(t.overlay), share)),
            &ctx.env.job,
        )
        .unwrap()
    } else {
        NetlistTiming::new_placed(
            &snap,
            &tk,
            &wk,
            None,
            opts,
            Box::new(NoWire),
            LitNets::default(),
            None,
            &ctx.env.job,
        )
        .unwrap()
    }
}

/// The least setup slack over all pins of the timer, and the sum of the finite slacks.
fn slacks(p: &mut NetlistTiming) -> (f64, f64) {
    let n = p.timer().graph().vertices();
    let (mut worst, mut sum) = (f64::INFINITY, 0.0);
    for v in 0..n {
        if let Ok(Some([r, f])) =
            p.timer_mut()
                .slack(VertexId(u32::try_from(v).unwrap()), Scenario(0), El::Late)
        {
            let s = r.min(f);
            if s.is_finite() {
                worst = worst.min(s);
                sum += s;
            }
        }
    }
    (worst, sum)
}

#[test]
fn the_trial_wire_model_times_wires_and_is_not_the_lumped_model() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), 1200);
    let epoch = ctx.db.snapshot().epoch;
    let mut none = provider(&mut ctx, false, 0.0);
    let mut trial = provider(&mut ctx, true, 0.1);
    let (w0, s0) = slacks(&mut none);
    let (w1, s1) = slacks(&mut trial);
    // Wires only add delay and load: no pin is faster, the totals fall, the worst slack too.
    assert!(w1 < w0, "worst slack {w1} against {w0}");
    assert!(s1 < s0, "slack sum {s1} against {s0}");
    assert!(trial.trial_overlay().is_some() && none.trial_overlay().is_none());
    assert_eq!(ctx.db.snapshot().epoch, epoch, "nothing was committed");
}

#[test]
fn a_placed_model_without_a_trial_is_syn0705() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let ctx = session(&reg, dir.path(), 1200);
    let snap = ctx.db.snapshot();
    let tk = TimingKnobs::from_values(&ctx.env.knobs).unwrap();
    let wk = WireKnobs::from_values(&ctx.env.knobs).unwrap();
    let e = NetlistTiming::new_placed(
        &snap,
        &tk,
        &wk,
        None,
        ProviderOpts {
            delay: DelayMode::Nldm,
        },
        Box::new(TrialWire),
        LitNets::default(),
        None,
        &ctx.env.job,
    )
    .err()
    .unwrap();
    assert_eq!(e.code(), &SYN0705);
    assert_eq!(
        e.message,
        "the wire model trial times nets on a trial placement, and the provider has none"
    );
}

/// A buffer added on a net sits at the place of the instance that drives the net.
#[test]
fn a_refresh_puts_a_new_buffer_at_its_driver() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), 1200);
    let mut p = provider(&mut ctx, true, 0.1);
    let job = ctx.env.job.clone();
    // The instance 0 and the net of its output pin.
    let (net, buf_cell) = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let pin = (0..d.pins.len())
            .find(|&q| {
                *d.pins.alive.get(q)
                    && d.pins.inst.get(q).raw() == 0
                    && ["Y", "X", "Q"].contains(&&**d.names.get(d.pins.port.get(q).raw()))
                    && d.pins.net.get(q).is_some()
            })
            .unwrap();
        (
            d.pins.net.get(pin).unwrap(),
            d.libs
                .as_ref()
                .unwrap()
                .cell("sky130_fd_sc_hd__buf_1")
                .unwrap(),
        )
    };
    let driver = p
        .trial_overlay()
        .unwrap()
        .inst_place(InstId::new(0))
        .unwrap();
    let mut t = ctx.db.begin();
    let top = t.design().top.unwrap();
    let out = t.add_net("trial_buf_o", top).unwrap();
    let b = t
        .add_inst("trial_buf", top, MasterRef::LibCell(buf_cell))
        .unwrap();
    let pa = t.add_pin(b, "A").unwrap();
    t.connect(pa, Some(net)).unwrap();
    let px = t.add_pin(b, "X").unwrap();
    t.connect(px, Some(out)).unwrap();
    let _ = t.commit("buffer");
    p.refresh(&ctx.db, LitNets::default(), &job).unwrap();
    let ov = p.trial_overlay().unwrap();
    let got = ov.inst_place(b).unwrap();
    assert_eq!((got.at, got.orient), (driver.at, Orient::N));
    // One new instance in 600 is below the limit, and it had a placed neighbour: no note.
    assert!(
        !p.notes().iter().any(|n| *n.code() == SYN0706),
        "{:?}",
        p.notes()
    );
    // The same refresh with a limit of 0 notes that the trial is out of date.
    let mut q = provider(&mut ctx, true, 0.0);
    let mut t = ctx.db.begin();
    let b2 = t
        .add_inst("trial_buf2", top, MasterRef::LibCell(buf_cell))
        .unwrap();
    let pa = t.add_pin(b2, "A").unwrap();
    t.connect(pa, Some(net)).unwrap();
    let _ = t.commit("buffer2");
    q.refresh(&ctx.db, LitNets::default(), &job).unwrap();
    let note = q.notes().iter().find(|n| *n.code() == SYN0706).unwrap();
    assert!(
        note.message
            .starts_with("1 of 1202 instances have been put at the centroid")
            && note.message.contains("limit synth.wire.refresh_share 0"),
        "{}",
        note.message
    );
}

/// The measurement behind the evidence table of the design page "Slack and wire models" (X-TRIAL).
/// Ignored: it reads a netlist, its constraints and a built library from the environment.
///
/// `SC_TRIAL_NETLIST`, `SC_TRIAL_SDC`, `SC_TRIAL_SCLIB` (the `.sclib` of the technology),
/// `SC_TRIAL_OUT` (a folder for `slacks.csv` and `run.json`), `SC_TRIAL_THREADS` (default: the
/// host's), `SC_TRIAL_SITE`, `SC_TRIAL_IO_LAYERS_HORIZONTAL`, `SC_TRIAL_IO_LAYERS_VERTICAL` (one layer each), and `SC_TRIAL_KNOBS` (`knob=value`, `,`
/// between them, for `synth.wire.*` and `place.global.*`). It reads the netlist, makes it unique
/// per module, runs the trial placement once (wall time, CPU time and the growth of the peak
/// resident set over the run) and writes the setup slack of every endpoint under `none` and
/// `trial`, in the delay modes `nldm` and `gain`, and after the committed `place.global`,
/// `place.legalize` and the Steiner wire model (the ceiling of the trial), to `slacks.csv`.
///
/// Run: `SC_TRIAL_NETLIST=.. nix develop -c cargo nextest run -p sc-app --release trial_placement::measure_trial --run-ignored only --no-capture`.
#[test]
#[ignore = "a measurement: needs SC_TRIAL_NETLIST, SC_TRIAL_SDC, SC_TRIAL_SCLIB and SC_TRIAL_OUT"]
#[allow(
    clippy::print_stdout,
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    reason = "a measurement: it prints the seconds, nothing reads them back"
)]
fn measure_trial() {
    use std::fmt::Write as _;
    use std::time::Instant;

    use sc_api::knob::KnobType;
    use sc_timing::wire::unit_rc::{UnitRc, layer_range, routing_layers};

    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set"));
    let out = std::path::PathBuf::from(var("SC_TRIAL_OUT"));
    std::fs::create_dir_all(&out).unwrap();
    let threads: usize = std::env::var("SC_TRIAL_THREADS")
        .ok()
        .map_or(0, |v| v.parse().unwrap());
    let reg = standard();
    let mut ctx = new_ctx();
    for d in WireTrialKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx.env.step = "step".into();
    for (name, v) in [
        ("synth.wire.site", "SC_TRIAL_SITE"),
        (
            "synth.wire.io_layers_horizontal",
            "SC_TRIAL_IO_LAYERS_HORIZONTAL",
        ),
        (
            "synth.wire.io_layers_vertical",
            "SC_TRIAL_IO_LAYERS_VERTICAL",
        ),
    ] {
        set(&mut ctx, name, KnobValue::List(vec![var(v)]));
    }
    for kv in std::env::var("SC_TRIAL_KNOBS")
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.is_empty())
    {
        let (k, v) = kv.split_once('=').unwrap();
        let def = reg.knob(k).unwrap_or_else(|| panic!("unknown knob `{k}`"));
        let value = match def.ty {
            KnobType::Int { .. } => KnobValue::Int(v.parse().unwrap()),
            KnobType::Float { .. } => KnobValue::Float(v.parse().unwrap()),
            _ => panic!("`{k}` is not a number knob"),
        };
        set(&mut ctx, k, def.check(&value).unwrap());
    }
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [var("SC_TRIAL_SCLIB")]}),
    )
    .unwrap();
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [var("SC_TRIAL_NETLIST")]}),
    )
    .unwrap();
    run(
        &reg,
        "io.read_sdc",
        &mut ctx,
        json!({"files": [var("SC_TRIAL_SDC")]}),
    )
    .unwrap();
    let mut t = ctx.db.begin();
    sc_db::uniquify(&mut t).unwrap();
    let _ = t.commit("uniquify");
    let _ = ctx.env.events.take_sorted();
    let snap = ctx.db.snapshot();
    let k = WireTrialKnobs::from_values(&ctx.env.knobs).unwrap();

    // The trial: wall time, CPU time and the growth of the peak resident set. The peak is
    // reset first (`clear_refs` 5), so it counts the run and what was resident before it.
    let status_kib = |key: &str| -> u64 {
        std::fs::read_to_string("/proc/self/status")
            .unwrap()
            .lines()
            .find_map(|l| l.strip_prefix(key))
            .and_then(|l| l.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
    };
    let cpu_s = || -> f64 {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let rest = &stat[stat.rfind(')').unwrap() + 2..];
        let f: Vec<&str> = rest.split_whitespace().collect();
        (f[11].parse::<f64>().unwrap() + f[12].parse::<f64>().unwrap()) / 100.0
    };
    let _ = std::fs::write("/proc/self/clear_refs", "5");
    let (rss0, cpu0, t0) = (status_kib("VmRSS:"), cpu_s(), Instant::now());
    let trial = run_at(
        if threads == 0 {
            std::thread::available_parallelism().map_or(1, usize::from)
        } else {
            threads
        },
        || trial_placement(&snap, &k, &mut ctx.env).unwrap(),
    )
    .unwrap();
    let (wall, cpu, hwm) = (
        t0.elapsed().as_secs_f64(),
        cpu_s() - cpu0,
        status_kib("VmHWM:"),
    );
    println!(
        "trial: {} cells, {} iterations, {} work units, overflow {:.3}, hpwl {:.4e} dbu, wall {wall:.2} s, cpu {cpu:.2} s, peak rss growth {} MiB (rss before {} MiB), core {} by {} dbu",
        trial.cells,
        trial.iters,
        trial.work,
        trial.overflow,
        trial.hpwl_dbu,
        hwm.saturating_sub(rss0) / 1024,
        rss0 / 1024,
        trial.overlay.core_width(),
        trial.overlay.core().hi.y - trial.overlay.core().lo.y,
    );
    let run_json = json!({
        "cells": trial.cells, "iters": trial.iters, "work": trial.work, "overflow": trial.overflow,
        "hpwl_dbu": trial.hpwl_dbu, "wall_s": wall, "cpu_s": cpu,
        "peak_growth_mib": hwm.saturating_sub(rss0) / 1024, "rss_before_mib": rss0 / 1024,
        "threads": threads,
    });
    std::fs::write(out.join("run.json"), run_json.to_string()).unwrap();

    // Endpoint slacks of the timings.
    let tk = TimingKnobs::from_values(&ctx.env.knobs).unwrap();
    let wk = WireKnobs::from_values(&ctx.env.knobs).unwrap();
    let unit = UnitRc::explicit(
        "signal",
        wk.signal_r_kohm_per_um,
        wk.signal_c_ff_per_um,
        !wk.signal_layer_range.is_empty(),
    )
    .unwrap()
    .unwrap_or_else(|| {
        let knob = "wire.signal_layer_range";
        let range = layer_range(knob, &wk.signal_layer_range).unwrap();
        let layers = snap.design.libs.as_ref().unwrap().layers();
        UnitRc::from_layers(&routing_layers(layers, range, knob).unwrap()).unwrap()
    });
    std::fs::write(
        out.join("unit_rc.json"),
        json!({"h": [unit.h.0, unit.h.1], "v": [unit.v.0, unit.v.1]}).to_string(),
    )
    .unwrap();
    let overlay = Arc::new(trial.overlay);
    let endpoints = |p: &mut NetlistTiming| -> std::collections::BTreeMap<String, f64> {
        let t = p.timer_mut();
        let slacks = t.endpoint_slacks(Scenario(0), El::Late).unwrap();
        slacks
            .into_iter()
            .map(|(i, s)| {
                let v = t.endpoints()[i].vertex;
                (t.name(v), s)
            })
            .collect()
    };
    let mut columns: Vec<(String, std::collections::BTreeMap<String, f64>)> = Vec::new();
    for (mode_name, mode) in [("nldm", DelayMode::Nldm), ("gain", DelayMode::Gain)] {
        let opts = ProviderOpts { delay: mode };
        let t1 = Instant::now();
        let mut none = NetlistTiming::new_placed(
            &snap,
            &tk,
            &wk,
            None,
            opts,
            Box::new(NoWire),
            LitNets::default(),
            None,
            &ctx.env.job,
        )
        .unwrap();
        let none_s = endpoints(&mut none);
        println!(
            "none/{mode_name}: build and update {:.2} s",
            t1.elapsed().as_secs_f64()
        );
        columns.push((format!("none_{mode_name}"), none_s));
        let t1 = Instant::now();
        let mut tr = NetlistTiming::new_placed(
            &snap,
            &tk,
            &wk,
            None,
            opts,
            Box::new(TrialWire),
            LitNets::default(),
            Some((overlay.clone(), k.refresh_share)),
            &ctx.env.job,
        )
        .unwrap();
        let tr_s = endpoints(&mut tr);
        println!(
            "trial/{mode_name}: build and update {:.2} s",
            t1.elapsed().as_secs_f64()
        );
        columns.push((format!("trial_{mode_name}"), tr_s));
    }

    // The ceiling: the committed flow on the same floorplan settings.
    let mut t = ctx.db.begin();
    if sc_db::flatten(&mut t).is_ok() {
        let _ = t.commit("flatten");
    } else {
        drop(t);
    }
    run(
        &reg,
        "floorplan.init",
        &mut ctx,
        json!({
            "utilisation": k.utilisation, "aspect_ratio": k.aspect_ratio,
            "core_margin_um": k.margin_um, "site": k.site.first(), "io_layers_horizontal": k.io_layers_horizontal, "io_layers_vertical": k.io_layers_vertical,
        }),
    )
    .unwrap();
    let t1 = Instant::now();
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    println!(
        "committed place.global: {:.2} s",
        t1.elapsed().as_secs_f64()
    );
    run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
    let steiner = TimingKnobs {
        wire: "steiner".to_owned(),
        delay_calc: "correlate".to_owned(),
        ..tk
    };
    let (mut timer, _) =
        sc_timing::Timer::new(&ctx.db.snapshot(), &steiner, &wk, &ctx.env.job).unwrap();
    timer.update_full(&ctx.env.job).unwrap();
    let placed: std::collections::BTreeMap<String, f64> = timer
        .endpoint_slacks(Scenario(0), El::Late)
        .unwrap()
        .into_iter()
        .map(|(i, s)| (timer.name(timer.endpoints()[i].vertex), s))
        .collect();
    columns.push(("placed_steiner".into(), placed));

    let mut csv = String::from("endpoint");
    for (n, _) in &columns {
        write!(csv, ",{n}").unwrap();
    }
    csv.push('\n');
    for name in columns[0].1.keys() {
        csv.push_str(name);
        for (_, c) in &columns {
            match c.get(name) {
                Some(s) => write!(csv, ",{s:?}").unwrap(),
                None => csv.push(','),
            }
        }
        csv.push('\n');
    }
    std::fs::write(out.join("slacks.csv"), csv).unwrap();
}

/// The share counts every instance put at a centroid since the trial, over several refreshes.
#[test]
fn the_stale_share_adds_up_over_refreshes() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), 1200);
    // 1200 cells: one new instance is 0.0008 of the netlist, two are 0.0017; the limit is 0.0012.
    let mut p = provider(&mut ctx, true, 0.0012);
    let job = ctx.env.job.clone();
    let (net, buf_cell) = {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let pin = (0..d.pins.len())
            .find(|&q| {
                *d.pins.alive.get(q)
                    && d.pins.inst.get(q).raw() == 0
                    && ["Y", "X", "Q"].contains(&&**d.names.get(d.pins.port.get(q).raw()))
                    && d.pins.net.get(q).is_some()
            })
            .unwrap();
        (
            d.pins.net.get(pin).unwrap(),
            d.libs
                .as_ref()
                .unwrap()
                .cell("sky130_fd_sc_hd__buf_1")
                .unwrap(),
        )
    };
    for (k, expect_note) in [(1, false), (2, true)] {
        let mut t = ctx.db.begin();
        let top = t.design().top.unwrap();
        let b = t
            .add_inst(&format!("late_buf{k}"), top, MasterRef::LibCell(buf_cell))
            .unwrap();
        let pa = t.add_pin(b, "A").unwrap();
        t.connect(pa, Some(net)).unwrap();
        let _ = t.commit("buffer");
        p.refresh(&ctx.db, LitNets::default(), &job).unwrap();
        let note = p.notes().iter().find(|n| *n.code() == SYN0706);
        assert_eq!(note.is_some(), expect_note, "refresh {k}: {:?}", p.notes());
        if let Some(n) = note {
            assert!(
                n.message.starts_with("2 of 1202 instances"),
                "{}",
                n.message
            );
        }
    }
}

/// An instance with no pin has no neighbour: it goes to the centre of the core, with a note.
#[test]
fn an_instance_without_a_neighbour_is_noted_syn0707() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), 1200);
    let mut p = provider(&mut ctx, true, 0.5);
    let job = ctx.env.job.clone();
    let cell = ctx
        .db
        .snapshot()
        .design
        .libs
        .as_ref()
        .unwrap()
        .cell("sky130_fd_sc_hd__buf_1")
        .unwrap();
    let mut t = ctx.db.begin();
    let top = t.design().top.unwrap();
    let lone = t.add_inst("lonely", top, MasterRef::LibCell(cell)).unwrap();
    let _ = t.commit("lonely");
    p.refresh(&ctx.db, LitNets::default(), &job).unwrap();
    let note = p.notes().iter().find(|n| *n.code() == SYN0707).unwrap();
    assert_eq!(
        note.message,
        "1 new instances have no placed neighbour and sit at the centre of the core"
    );
    let ov = p.trial_overlay().unwrap();
    let c = ov.core();
    assert_eq!(
        ov.inst_place(lone).unwrap().at,
        sc_core::geom::Point {
            x: i32::midpoint(c.lo.x, c.hi.x),
            y: i32::midpoint(c.lo.y, c.hi.y)
        }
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
