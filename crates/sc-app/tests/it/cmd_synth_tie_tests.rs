//! The tie cell stage through the registry (`sc_cmd_synth`, the sky130 library).

//! Why this file is Rust: the `ties` stage of `synthesize` through the registry on the sky130
//! library (the DEF and Bookshelf writers, the contract, the note on a placed design, the map knob
//! `tie.cell`, the pipeline of the step). The pass itself is tested on IR text
//! (`sc-synth/tests/passes/insert_ties`) and on hand-built libraries (`sc-synth/tests/it/insert_ties.rs`).
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::{Diagnostic, Severity};
use sc_api::fact::Fact;
use sc_api::knob::{KnobValue, Knobs};
use sc_core::geom::{Orient, Point, Rect};
use sc_db::{Db, PlaceStatus};
use sc_kernel::Ctx;
use sc_libbuild::LibFitKnobs;
use sc_synth::SynthKnobs;
use serde_json::json;
use std::collections::BTreeMap;

use sc_app::{BuildId, Registry};
use sc_synth::TieKnobs;

fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn new_ctx() -> Ctx {
    let mut ctx = Ctx::new(Db::new());
    // The command declares only `synth.dont_use` of the `synth` knobs, so a step has only that.
    let synth = SynthKnobs::defs()
        .into_iter()
        .filter(|d| d.name == "synth.dont_use" || d.name == "synth.self_check_patterns");
    let defs = LibFitKnobs::defs()
        .into_iter()
        .chain(TieKnobs::defs())
        .chain(synth)
        .chain(sc_synth::RunSelfCheck::defs());
    for d in defs {
        ctx.env.knobs.insert(d.name, d.default);
    }
    // The self-check runs, so the runner raises no `SYN1604` note.
    ctx.env
        .knobs
        .insert("run.self_check".into(), KnobValue::Bool(true));
    ctx
}

fn run(
    reg: &Registry,
    id: &str,
    ctx: &mut Ctx,
    p: serde_json::Value,
) -> Result<serde_json::Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

/// The `ties` stage of `synthesize` alone: its output.
fn ties(reg: &Registry, ctx: &mut Ctx) -> Result<serde_json::Value, Diagnostic> {
    let out = run(
        reg,
        "synthesize",
        ctx,
        json!({"from": "ties", "to": "ties"}),
    )?;
    assert_eq!(out["stages"], json!(["ties"]), "{out}");
    Ok(out["ties"].clone())
}

/// Builds the sky130 library into `dir/<name>`.
fn sclib(reg: &Registry, dir: &std::path::Path, name: &str) -> String {
    let hd = sc_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let out = dir.join(name).display().to_string();
    let p = json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": out,
    });
    run(reg, "lib.build", &mut new_ctx(), p).unwrap();
    out
}

fn load(reg: &Registry, lib: &str) -> Ctx {
    let mut ctx = new_ctx();
    run(
        reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [lib]}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

/// A session with the library loaded, the Verilog `text` read and a floorplan (a die and one
/// row), which the writers need.
fn netlist(reg: &Registry, dir: &std::path::Path, lib: &str, text: &str) -> Ctx {
    let mut ctx = load(reg, lib);
    let v = dir.join("n.v");
    std::fs::write(&v, text).unwrap();
    run(reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    let mut t = ctx.db.begin();
    t.set_die(Some(Rect {
        lo: Point { x: 0, y: 0 },
        hi: Point { x: 9200, y: 5440 },
    }))
    .unwrap();
    t.add_row(
        "r0",
        "unithd",
        Point { x: 0, y: 0 },
        Orient::N,
        20,
        Point { x: 460, y: 0 },
    );
    // The cells of these netlists have no readers; the stage `ties` must keep them.
    let insts = t.design().insts.len();
    for i in (0..insts).map(sc_core::id::InstId::new) {
        if t.design().insts.is_alive(i) {
            t.set_inst_keep(i, true).unwrap();
        }
    }
    let _ = t.commit("floorplan");
    let _ = ctx.env.events.take_sorted();
    ctx
}

fn events(ctx: &mut Ctx) -> Vec<Diagnostic> {
    let (events, _) = ctx.env.events.take_sorted();
    events.into_iter().map(|(_, _, d)| d).collect()
}

fn write_def(reg: &Registry, ctx: &mut Ctx, path: &std::path::Path) -> Result<String, Diagnostic> {
    let out = path.display().to_string();
    run(
        reg,
        "io.write_def",
        ctx,
        json!({"out": out, "def_version": "5.8"}),
    )?;
    Ok(std::fs::read_to_string(path).unwrap())
}

/// Two high loads on `u3`, one high on `u1`, one low on `u2`.
const LITERALS_V: &str = "module top (a, y, z);\n  input a;\n  output y;\n  output z;\n  \
    sky130_fd_sc_hd__nand2_1 u1 (.A(a), .B(1'b1), .Y(y));\n  \
    sky130_fd_sc_hd__nor2_1 u2 (.A(a), .B(1'b0), .Y(z));\n  \
    sky130_fd_sc_hd__and2_1 u3 (.A(1'b1), .B(1'b1), .X());\nendmodule\n";

/// Counts live pins whose net is constant.
fn constant_pins(ctx: &Ctx) -> usize {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let pins = d.net_pins();
    (0..d.nets.len())
        .filter(|&n| *d.nets.alive.get(n) && d.nets.constant.get(n).is_some())
        .map(|n| pins.row(n as usize).len())
        .sum()
}

/// One mark: a kept instance that a later `set_dont_touch ... false` of the constraints unmarks
/// is removed by the stage as an unread instance, and without the command it stays. The marks
/// are those of the timer (`sc_timing::ctx::dont_touch_marks`), the same set as in every step
/// that edits the netlist.
#[test]
fn a_later_unmark_of_a_kept_instance_lets_the_stage_remove_it() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    // `u3` reads only constants and nothing reads it; `netlist` gives every instance the keep flag.
    let mut kept = netlist(&reg, dir.path(), &lib, LITERALS_V);
    assert_eq!(ties(&reg, &mut kept).unwrap()["unread_instances"], 0);
    let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
    // The timer that resolves the constraints reads the timing and wire knobs.
    for d in sc_timing::TimingKnobs::defs()
        .into_iter()
        .chain(sc_timing::WireKnobs::defs())
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    let sdc = dir.path().join("unmark.sdc");
    std::fs::write(&sdc, "set_dont_touch [get_cells u3] false\n").unwrap();
    run(&reg, "io.read_sdc", &mut ctx, json!({"files": [sdc]})).unwrap();
    let _ = ctx.env.events.take_sorted();
    let out = ties(&reg, &mut ctx).unwrap();
    assert_eq!(out["unread_instances"], 1, "{out}");
    let notes = events(&mut ctx);
    let note = notes
        .iter()
        .find(|n| n.code().as_str() == "SYN1608")
        .unwrap_or_else(|| panic!("{notes:?}"));
    assert!(note.message.contains("u3"), "{}", note.message);
}

#[test]
fn verilog_constants_reach_def() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
    let def = dir.path().join("o.def");
    // Without ties the writer refuses.
    let e = write_def(&reg, &mut ctx, &def).unwrap_err();
    assert_eq!(e.code().as_str(), "DEF0205", "{e:?}");
    assert_eq!(constant_pins(&ctx), 4);

    let out = ties(&reg, &mut ctx).unwrap();
    assert_eq!(
        out,
        json!({
            "unread_instances": 0,
            "ties_low": 1,
            "ties_high": 1,
            "ties_both": 1,
            "loads": 4,
            "cell_low": "sky130_fd_sc_hd__conb_1",
            "cell_high": "sky130_fd_sc_hd__conb_1",
            "netlist": {
            "cells": 4, "flops": 0, "latches": 0, "clock_gates": 0, "area_um2": 17.5168,
            // Pins: 3 per gate, 2 for the tie cell. Nets: a, y, z and the nets of the ties.
            // Depth: the tie cell, then the gate it drives. Fanout: the tied-high net.
            "instance_pins": 11, "ports": 3, "nets": 7, "logic_depth": 2, "largest_fanout": 3,
            "logic_depth_no_repeaters": 2,
            // The `and2` with no output pin connected reads nothing: it is dead.
            "dead_cells": 1, "dead_area_um2": 6.256,
            "classes": {
                "inverter": {"cells": 0, "area_um2": 0.0}, "buffer": {"cells": 0, "area_um2": 0.0},
                "flop": {"cells": 0, "area_um2": 0.0}, "latch": {"cells": 0, "area_um2": 0.0},
                "clock_gate": {"cells": 0, "area_um2": 0.0}, "other": {"cells": 0, "area_um2": 0.0},
                "logic": {"cells": 4, "area_um2": 17.5168},
            },
            "cell_mix": {"inverters": 0, "buffers": 0, "flops": 0, "other": 4},
            "flop_area_share": 0.0,
            "flop_array_cells": 0, "flop_array_area_share": 0.0,
            "array_memories": 0, "array_groupings_max": 0, "array_shared_pairs_min": 0,
            "high_fanout_nets": 0, "high_fanout_net_share": 0.0,
            },
        })
    );
    assert_eq!(constant_pins(&ctx), 0);
    assert_eq!(events(&mut ctx).len(), 0);

    let text = write_def(&reg, &mut ctx, &def).unwrap();
    assert!(!text.contains("<const"), "{text}");
    // One `conb_1` serves both values.
    assert!(
        text.contains("- tie_both_0 sky130_fd_sc_hd__conb_1"),
        "{text}"
    );
    assert!(
        !text.contains("tie_lo_") && !text.contains("tie_hi_"),
        "{text}"
    );
    assert!(!text.contains("tie_both_1"), "{text}");
    // The low output drives `u2`; the high output drives the three high loads.
    assert!(
        text.contains("- tie_both_0_lo_net ( u2 B ) ( tie_both_0 LO ) ;"),
        "{text}"
    );
    assert!(
        text.contains("- tie_both_0_hi_net ( u1 B ) ( u3 A ) ( u3 B ) ( tie_both_0 HI ) ;"),
        "{text}"
    );
    // The new cell is unplaced.
    assert!(text.contains("- tie_both_0 sky130_fd_sc_hd__conb_1 + UNPLACED"));
}

#[test]
fn verilog_constants_reach_bookshelf() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    // Bookshelf has no top ports.
    let v = "module top ();\n  wire n;\n  \
        sky130_fd_sc_hd__nand2_1 u1 (.A(n), .B(1'b1), .Y(n));\n  \
        sky130_fd_sc_hd__nor2_1 u2 (.A(n), .B(1'b0), .Y());\n  \
        sky130_fd_sc_hd__and2_1 u3 (.A(1'b1), .B(1'b1), .X());\nendmodule\n";
    let mut ctx = netlist(&reg, dir.path(), &lib, v);
    let p = |ext: &str| dir.path().join(format!("o.{ext}")).display().to_string();
    let args = json!({
        "aux": p("aux"), "nodes": p("nodes"), "nets": p("nets"), "pl": p("pl"), "scl": p("scl"),
    });
    let e = run(&reg, "io.write_bookshelf", &mut ctx, args.clone()).unwrap_err();
    assert_eq!(e.code().as_str(), "BKS0205", "{e:?}");

    ties(&reg, &mut ctx).unwrap();
    run(&reg, "io.write_bookshelf", &mut ctx, args).unwrap();
    let nodes = std::fs::read_to_string(p("nodes")).unwrap();
    // 3 logic cells and 1 tie cell.
    assert!(nodes.contains("NumNodes : 4"), "{nodes}");
}

#[test]
fn sky130_tie_cell_in_the_knob_is_app0901() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
    let before = ctx.db.snapshot();
    // The only tie cell of the library is `conb_1`; a pattern removes it.
    ctx.env.knobs.insert(
        "synth.dont_use".into(),
        KnobValue::List(vec!["sky130_fd_sc_hd__conb_?".to_owned()]),
    );
    let e = ties(&reg, &mut ctx).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0901", "{e:?}");
    let _ = events(&mut ctx);
    let after = ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    // A pattern that matches no tie cell changes nothing.
    ctx.env.knobs.insert(
        "synth.dont_use".into(),
        KnobValue::List(vec!["sky130_fd_sc_hd__lpflow_*".to_owned()]),
    );
    let out = ties(&reg, &mut ctx).unwrap();
    assert_eq!(out["cell_low"], "sky130_fd_sc_hd__conb_1");
}

/// The stage `ties` takes back the removal of the unread instances when the tie cells fail (the
/// command `synth.insert_ties` takes its own mark, and `synthesize` takes one around its stages): the library has no usable tie cell, and the instance that nothing reads is still
/// there afterwards.
#[test]
fn a_failed_tie_stage_leaves_the_unread_instances_in_place() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
    // `u3` reads only constants and nothing reads it: without the keep flag the pass removes it.
    let mut t = ctx.db.begin();
    let u3 = (0..t.design().insts.len())
        .map(sc_core::id::InstId::new)
        .find(|&i| t.name(*t.design().insts.name.get(i.raw())) == "u3")
        .unwrap();
    t.set_inst_keep(u3, false).unwrap();
    let _ = t.commit("unkeep");
    ctx.env.knobs.insert(
        "synth.dont_use".into(),
        KnobValue::List(vec!["sky130_fd_sc_hd__conb_?".to_owned()]),
    );
    let live = |c: &Ctx| {
        let snap = c.db.snapshot();
        let d = &snap.design;
        (0..d.insts.len())
            .filter(|&i| *d.insts.alive.get(i))
            .count()
    };
    let before = live(&ctx);
    let e = ties(&reg, &mut ctx).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0901", "{e:?}");
    assert_eq!(live(&ctx), before, "the removal of `u3` is taken back");
}

#[test]
fn runs_are_deterministic() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    let mut texts = Vec::new();
    let mut designs = Vec::new();
    for k in 0..2 {
        let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
        ties(&reg, &mut ctx).unwrap();
        texts.push(write_def(&reg, &mut ctx, &dir.path().join(format!("d{k}.def"))).unwrap());
        designs.push(ctx.db.snapshot());
    }
    assert_eq!(texts[0], texts[1]);
    assert!(designs[0].design.content_eq(&designs[1].design));
}

fn set_cells(ctx: &mut Ctx, cells: &[(&str, &str)]) {
    let map: BTreeMap<String, String> = cells
        .iter()
        .map(|(n, w)| ((*n).to_owned(), (*w).to_owned()))
        .collect();
    ctx.env.knobs.insert("tie.cell".into(), KnobValue::Map(map));
}

#[test]
fn named_cell_is_checked() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
    let before = ctx.db.snapshot();
    for name in ["no_such_cell", "sky130_fd_sc_hd__nand2_1"] {
        set_cells(&mut ctx, &[(name, "both")]);
        let e = ties(&reg, &mut ctx).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0902", "{e:?}");
        assert!(e.message.contains(name), "{}", e.message);
        let _ = events(&mut ctx);
    }
    let after = ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    // A cell for one constant; the other is chosen by function.
    set_cells(&mut ctx, &[("sky130_fd_sc_hd__conb_1", "low")]);
    let out = ties(&reg, &mut ctx).unwrap();
    assert_eq!(out["cell_low"], "sky130_fd_sc_hd__conb_1");
    assert_eq!(out["cell_high"], "sky130_fd_sc_hd__conb_1");
}

#[test]
fn a_placed_or_fixed_design_gets_a_note() {
    for status in [PlaceStatus::Placed, PlaceStatus::Fixed] {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let lib = sclib(&reg, dir.path(), "hd.sclib");
        let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
        let mut t = ctx.db.begin();
        let inst = sc_core::id::InstId::new(0);
        t.place(inst, Point { x: 0, y: 0 }, Orient::N, status)
            .unwrap();
        let _ = t.commit("place one");
        ties(&reg, &mut ctx).unwrap();
        let ev = events(&mut ctx);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!(ev[0].code().as_str(), "APP0904");
        assert_eq!(ev[0].severity(), Severity::Note);
        assert!(
            ev[0].message.starts_with("1 tie cells"),
            "{}",
            ev[0].message
        );
    }
}

#[test]
fn contract() {
    let m = sc_cmd_synth::PIPELINES
        .iter()
        .find(|p| p.command == "synthesize" && p.stage == "ties")
        .and_then(|p| p.meta)
        .unwrap()();
    assert_eq!(m.requires, [Fact::Library, Fact::Netlist]);
    assert_eq!(m.provides, []);
    assert_eq!(
        m.invalidates,
        [
            Fact::Placed,
            Fact::Legal,
            Fact::Parasitics,
            Fact::GlobalRouted
        ]
    );
    assert_eq!(
        m.knobs,
        [
            "tie",
            "synth.dont_use",
            "synth.self_check_patterns",
            "run.self_check"
        ]
    );
    assert!(m.undoable);
}

/// The plan of a step that names `insert_ties` with these options.
fn plan(options: &[(&str, KnobValue)]) -> std::sync::Arc<sc_api::pipeline::PipelinePlan> {
    std::sync::Arc::new(sc_api::pipeline::PipelinePlan {
        passes: vec![sc_api::pipeline::PassPlan {
            name: "insert_ties".to_owned(),
            options: options
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
        }],
    })
}

#[test]
fn the_options_of_the_pass_in_the_pipeline_win_over_the_knobs_of_the_step() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
    ctx.env.pipeline = Some(plan(&[("tie.max_fanout", KnobValue::Int(2))]));
    let out = ties(&reg, &mut ctx).unwrap();
    assert_eq!(out["ties_high"], 2, "{out}");
    assert_eq!(out["ties_low"], 1, "{out}");
    assert_eq!(out["loads"], 4, "{out}");
    assert_eq!(ctx.env.unread_option(), None, "the pass read its option");
    // The knob of the step is untouched, and a step with no pipeline reads it.
    let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
    let out = ties(&reg, &mut ctx).unwrap();
    assert_eq!(out["ties_high"], 1, "{out}");
}

#[test]
fn an_option_the_pass_does_not_read_is_reported_after_the_step() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
    ctx.env.pipeline = Some(plan(&[("sat.inproc_conflicts", KnobValue::Int(5))]));
    ties(&reg, &mut ctx).unwrap();
    assert_eq!(
        ctx.env.unread_option(),
        Some(("insert_ties".to_owned(), "sat.inproc_conflicts".to_owned()))
    );
}

#[test]
fn a_pipeline_that_leaves_the_pass_out_changes_nothing() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
    ctx.env.pipeline = Some(std::sync::Arc::new(sc_api::pipeline::PipelinePlan {
        passes: Vec::new(),
    }));
    let before = ctx.db.snapshot();
    let out = ties(&reg, &mut ctx).unwrap();
    assert_eq!(out["loads"], 0, "{out}");
    let after = ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    assert!(before.design.content_eq(&after.design));
}
