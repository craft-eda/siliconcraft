#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::{Diagnostic, Severity};
use sc_api::fact::Fact;
use sc_api::knob::{KnobValue, Knobs};
use sc_core::geom::{Orient, Point, Rect};
use sc_db::library::{Function, PinDirection};
use sc_db::{Db, PlaceStatus};
use sc_kernel::Ctx;
use sc_libbuild::LibFitKnobs;
use sc_synth::SynthKnobs;
use serde_json::json;
use std::collections::BTreeMap;

use super::TieKnobs;
use crate::{BuildId, Registry};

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

/// The library of `lib` with every tie cell marked `dont_use`, in `dir/<name>`.
fn sclib_without_ties(lib: &str, dir: &std::path::Path, name: &str) -> String {
    let bytes = std::fs::read(lib).unwrap();
    let (mut library, input_hash, meta) = sc_db::library::format::decode(&bytes).unwrap();
    let mut marked = 0;
    for m in &mut library.masters {
        let no_input = m.pins.iter().all(|p| p.direction != PinDirection::Input);
        let constant_out = m.pins.iter().any(|p| {
            p.direction == PinDirection::Output
                && matches!(&p.function, Some(Function::TruthTable { vars, .. }) if vars.is_empty())
        });
        if no_input && constant_out {
            m.dont_use = true;
            marked += 1;
        }
    }
    assert!(marked > 0, "the library has no tie cell to remove");
    let out = dir.join(name);
    std::fs::write(
        &out,
        sc_db::library::format::encode(&library, input_hash, &meta).unwrap(),
    )
    .unwrap();
    out.display().to_string()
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

    let out = run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap();
    assert_eq!(
        out,
        json!({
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

    run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap();
    run(&reg, "io.write_bookshelf", &mut ctx, args).unwrap();
    let nodes = std::fs::read_to_string(p("nodes")).unwrap();
    // 3 logic cells and 1 tie cell.
    assert!(nodes.contains("NumNodes : 4"), "{nodes}");
}

#[test]
fn library_without_tie_cells_is_app0901() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let full = sclib(&reg, dir.path(), "hd.sclib");
    let lib = sclib_without_ties(&full, dir.path(), "none.sclib");
    let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
    let before = ctx.db.snapshot();
    let e = run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0901", "{e:?}");
    assert!(e.message.contains("constant 0"), "{}", e.message);
    // Both constants are missing: the other error is emitted as an event.
    let ev = events(&mut ctx);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0].code().as_str(), "APP0901");
    assert!(ev[0].message.contains("constant 1"), "{}", ev[0].message);
    // The design is untouched.
    let after = ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    assert!(before.design.content_eq(&after.design));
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
    let e = run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0901", "{e:?}");
    let _ = events(&mut ctx);
    let after = ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    // A pattern that matches no tie cell changes nothing.
    ctx.env.knobs.insert(
        "synth.dont_use".into(),
        KnobValue::List(vec!["sky130_fd_sc_hd__lpflow_*".to_owned()]),
    );
    let out = run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap();
    assert_eq!(out["cell_low"], "sky130_fd_sc_hd__conb_1");
}

#[test]
fn second_run_changes_nothing() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
    run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap();
    let first = ctx.db.snapshot();
    let out = run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap();
    assert_eq!(
        out,
        json!({
            "ties_low": 0, "ties_high": 0, "ties_both": 0, "loads": 0, "cell_low": null, "cell_high": null,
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
    let second = ctx.db.snapshot();
    assert_eq!(first.epoch, second.epoch);
    assert!(first.design.content_eq(&second.design));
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
        run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap();
        texts.push(write_def(&reg, &mut ctx, &dir.path().join(format!("d{k}.def"))).unwrap());
        designs.push(ctx.db.snapshot());
    }
    assert_eq!(texts[0], texts[1]);
    assert!(designs[0].design.content_eq(&designs[1].design));
}

#[test]
fn fanout_knob_splits_a_shared_tie() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    let mut ctx = netlist(&reg, dir.path(), &lib, LITERALS_V);
    ctx.env
        .knobs
        .insert("tie.max_fanout".into(), KnobValue::Int(2));
    let out = run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap();
    // Without the knob three high loads share one tie; with 2 they make a tie of two and a
    // tie of one.
    assert_eq!(out["ties_high"], 2);
    assert_eq!(out["ties_low"], 1);
    assert_eq!(out["loads"], 4);
    assert_eq!(constant_pins(&ctx), 0);
    write_def(&reg, &mut ctx, &dir.path().join("o.def")).unwrap();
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
        let e = run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0902", "{e:?}");
        assert!(e.message.contains(name), "{}", e.message);
        let _ = events(&mut ctx);
    }
    let after = ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    // A cell for one constant; the other is chosen by function.
    set_cells(&mut ctx, &[("sky130_fd_sc_hd__conb_1", "low")]);
    let out = run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap();
    assert_eq!(out["cell_low"], "sky130_fd_sc_hd__conb_1");
    assert_eq!(out["cell_high"], "sky130_fd_sc_hd__conb_1");
}

#[test]
fn constant_net_with_a_driver_is_app0903() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    let v = "module top (a, y);\n  input a;\n  output y;\n  wire n;\n  assign n = 1'b1;\n  \
        sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(n));\n  \
        sky130_fd_sc_hd__buf_1 u2 (.A(n), .X(y));\nendmodule\n";
    let mut ctx = netlist(&reg, dir.path(), &lib, v);
    let before = ctx.db.snapshot();
    let e = run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0903", "{e:?}");
    assert!(
        e.message.contains("`n`") && e.message.contains("`u1`") && e.message.contains("`Y`"),
        "{}",
        e.message
    );
    let after = ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
}

#[test]
fn output_port_on_a_constant_gets_a_tie() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    let v = "module top (a, y, z);\n  input a;\n  output y;\n  output z;\n  assign z = 1'b0;\n  \
        sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(y));\nendmodule\n";
    let mut ctx = netlist(&reg, dir.path(), &lib, v);
    let out = run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap();
    assert_eq!(out["ties_low"], 1);
    assert_eq!(out["loads"], 1);
    let text = write_def(&reg, &mut ctx, &dir.path().join("o.def")).unwrap();
    assert!(
        text.contains("- tie_lo_0_net ( tie_lo_0 LO ) ( PIN z ) ;"),
        "{text}"
    );
}

#[test]
fn tie_names_avoid_existing_names() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib(&reg, dir.path(), "hd.sclib");
    let v = "module top (a, y);\n  input a;\n  output y;\n  wire tie_hi_0_net;\n  \
        sky130_fd_sc_hd__buf_1 tie_hi_1 (.A(a), .X(tie_hi_0_net));\n  \
        sky130_fd_sc_hd__nand2_1 u1 (.A(tie_hi_0_net), .B(1'b1), .Y(y));\nendmodule\n";
    let mut ctx = netlist(&reg, dir.path(), &lib, v);
    run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap();
    let text = write_def(&reg, &mut ctx, &dir.path().join("o.def")).unwrap();
    // `tie_hi_0` would need the net name `tie_hi_0_net`, and `tie_hi_1` is an instance.
    assert!(
        text.contains("- tie_hi_2 sky130_fd_sc_hd__conb_1"),
        "{text}"
    );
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
        run(&reg, "synth.insert_ties", &mut ctx, json!({})).unwrap();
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
    let reg = standard();
    let m = reg.command("synth.insert_ties").unwrap().meta();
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
