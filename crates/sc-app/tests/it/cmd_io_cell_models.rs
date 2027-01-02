//! The commands of `sc_cmd_io::cell_models`, through the registry.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::command::CommandKind;
use craft_api::diag::{Diagnostic, Severity};
use craft_api::fact::Fact;
use craft_api::knob::Knobs;
use craft_db::Db;
use craft_kernel::Ctx;
use sc_libbuild::LibFitKnobs;
use serde_json::json;

use craft_cmd_base::BuildId;
use sc_app::Registry;

fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn run(
    reg: &Registry,
    ctx: &mut Ctx,
    p: serde_json::Value,
) -> Result<serde_json::Value, Diagnostic> {
    reg.command("io.write_cell_models")
        .unwrap()
        .run_json(ctx, p)
}

/// A session with the sky130 library built and loaded and the small netlist read.
fn session(reg: &Registry, dir: &std::path::Path) -> Ctx {
    session_with(reg, dir, true)
}

/// [`session`] with or without the netlist read.
fn session_with(reg: &Registry, dir: &std::path::Path, netlist: bool) -> Ctx {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let sclib = dir.join("hd.sclib").display().to_string();
    let mut ctx = Ctx::new(Db::new());
    for d in LibFitKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    let build = json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": sclib,
    });
    reg.command("lib.build")
        .unwrap()
        .run_json(&mut ctx, build)
        .unwrap();
    reg.command("lib.load")
        .unwrap()
        .run_json(&mut ctx, json!({"corner": "tt", "sclib": [sclib]}))
        .unwrap();
    if netlist {
        let path = dir.join("n.v");
        std::fs::write(&path, craft_testdata::SKY130_SMALL_V).unwrap();
        reg.command("io.read_verilog")
            .unwrap()
            .run_json(&mut ctx, json!({"files": [path.display().to_string()]}))
            .unwrap();
    }
    let _ = ctx.env.events.take_sorted();
    ctx
}

fn events(ctx: &mut Ctx) -> Vec<Diagnostic> {
    let (events, _) = ctx.env.events.take_sorted();
    events.into_iter().map(|(_, _, d)| d).collect()
}

#[test]
fn contract() {
    let reg = standard();
    let m = reg.command("io.write_cell_models").unwrap().meta();
    assert_eq!(m.outputs, ["path"]);
    assert_eq!(m.requires, [Fact::Library]);
    assert!(m.provides.is_empty() && m.invalidates.is_empty());
    assert_eq!(m.kind, CommandKind::Query);
}

#[test]
fn the_cells_of_the_netlist_are_written_by_default() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let out = dir.path().join("cells.v").display().to_string();
    let r = run(&reg, &mut ctx, json!({"path": out})).unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    assert_eq!(r["path"], json!(out));
    assert_eq!(r["bytes"], json!(text.len()));
    assert_eq!(r["logicless"], 0);
    // One module for each distinct cell of the netlist, in name order.
    let used: std::collections::BTreeSet<String> = craft_testdata::SKY130_SMALL_V
        .split_whitespace()
        .filter(|w| w.starts_with("sky130_fd_sc_hd__"))
        .map(str::to_owned)
        .collect();
    let written: Vec<&str> = text
        .lines()
        .filter_map(|l| l.strip_prefix("module "))
        .map(|l| l.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(written.len() as u64, r["modules"].as_u64().unwrap());
    assert_eq!(written, used.iter().map(String::as_str).collect::<Vec<_>>());
    assert_ne!(written.len(), 0);
    // The text does not depend on the run.
    let again = dir.path().join("again.v").display().to_string();
    run(&reg, &mut ctx, json!({"path": again})).unwrap();
    assert_eq!(std::fs::read_to_string(&again).unwrap(), text);
}

#[test]
fn named_cells_write_only_those_and_count_cells_with_no_logic() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let out = dir.path().join("cells.v").display().to_string();
    let r = run(
        &reg,
        &mut ctx,
        json!({"path": out, "cells": ["sky130_fd_sc_hd__nand2_1", "sky130_fd_sc_hd__fill_1"]}),
    )
    .unwrap();
    assert_eq!(r["modules"], 2);
    assert_eq!(r["logicless"], 1);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.contains("module sky130_fd_sc_hd__nand2_1 ("), "{text}");
    assert!(text.contains("module sky130_fd_sc_hd__fill_1 ("), "{text}");
    let notes = events(&mut ctx);
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert_eq!(notes[0].code().as_str(), "VLG0218");
    assert_eq!(notes[0].severity(), Severity::Note);
    assert!(
        notes[0].message.contains("first sky130_fd_sc_hd__fill_1"),
        "{}",
        notes[0].message
    );
    // The ports are in name order: every run says so.
    assert_eq!(notes[1].code().as_str(), "VLG0224");
    assert_eq!(notes[1].severity(), Severity::Note);
    assert!(
        notes[1].message.contains("name order") && notes[1].message.contains("by name"),
        "{}",
        notes[1].message
    );
}

#[test]
fn clock_gates_with_no_latch_group_are_counted_in_one_note() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let out = dir.path().join("cells.v").display().to_string();
    let r = run(
        &reg,
        &mut ctx,
        json!({"path": out, "cells": [
            "sky130_fd_sc_hd__sdlclkp_1", "sky130_fd_sc_hd__dlclkp_1", "sky130_fd_sc_hd__nand2_1"
        ]}),
    )
    .unwrap();
    assert_eq!(r["gates_by_value"], 2);
    let notes = events(&mut ctx);
    let codes: Vec<&str> = notes.iter().map(|n| n.code().as_str()).collect();
    assert_eq!(codes, ["VLG0223", "VLG0224"], "{notes:?}");
    assert_eq!(notes[0].severity(), Severity::Note);
    assert!(
        notes[0].message.starts_with("2 clock gates")
            && notes[0].message.contains("active high")
            && notes[0].message.contains("first sky130_fd_sc_hd__dlclkp_1"),
        "{}",
        notes[0].message
    );
    // No gate: no such note.
    let r = run(
        &reg,
        &mut ctx,
        json!({"path": out, "cells": ["sky130_fd_sc_hd__nand2_1"]}),
    )
    .unwrap();
    assert_eq!(r["gates_by_value"], 0);
    let codes: Vec<String> = events(&mut ctx)
        .iter()
        .map(|n| n.code().as_str().to_owned())
        .collect();
    assert_eq!(codes, ["VLG0224"]);
}

#[test]
fn a_request_that_selects_no_cell_is_an_error_and_writes_no_file() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("cells.v").display().to_string();
    // No netlist is loaded: the default selection is empty.
    let mut ctx = session_with(&reg, dir.path(), false);
    let e = run(&reg, &mut ctx, json!({"path": out})).unwrap_err();
    assert_eq!(e.code().as_str(), "VLG0220");
    assert!(
        e.message.contains("no instance of a library cell") && e.message.contains("netlist"),
        "{}",
        e.message
    );
    // The empty list of cells.
    let mut ctx = session(&reg, dir.path());
    let e = run(&reg, &mut ctx, json!({"path": out, "cells": []})).unwrap_err();
    assert_eq!(e.code().as_str(), "VLG0220");
    assert_eq!(e.message, "`cells` is empty");
    assert!(!std::path::Path::new(&out).exists());
    assert!(!std::path::Path::new(&format!("{out}.partial")).exists());
}

#[test]
fn the_file_is_written_by_a_rename_and_no_partial_file_stays() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let out = dir.path().join("cells.v").display().to_string();
    run(&reg, &mut ctx, json!({"path": out})).unwrap();
    assert!(!std::path::Path::new(&format!("{out}.partial")).exists());
    // A partial file that cannot be written: the error names the path and the file of the
    // earlier run stays as it was.
    let before = std::fs::read_to_string(&out).unwrap();
    std::fs::create_dir(format!("{out}.partial")).unwrap();
    let e = run(
        &reg,
        &mut ctx,
        json!({"path": out, "cells": ["sky130_fd_sc_hd__nand2_1"]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002");
    assert!(e.message.contains(&out), "{}", e.message);
    assert_eq!(std::fs::read_to_string(&out).unwrap(), before);
    std::fs::remove_dir(format!("{out}.partial")).unwrap();
    // A target that cannot be replaced (a directory): the error names the path, and the
    // partial file is removed.
    let target = dir.path().join("taken");
    std::fs::create_dir(&target).unwrap();
    let t = target.display().to_string();
    let e = run(&reg, &mut ctx, json!({"path": t})).unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002");
    assert!(e.message.contains(&t), "{}", e.message);
    assert!(!std::path::Path::new(&format!("{t}.partial")).exists());
    assert!(target.is_dir());
}

#[test]
fn a_wrong_request_is_an_error_with_its_code() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let out = dir.path().join("cells.v").display().to_string();
    let e = run(
        &reg,
        &mut ctx,
        json!({"path": out, "cells": [], "all": true}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "VLG0219");
    let e = run(&reg, &mut ctx, json!({"path": out, "cells": ["nope_1"]})).unwrap_err();
    assert_eq!(e.code().as_str(), "VLG0216");
    assert!(e.message.contains("nope_1"), "{}", e.message);
    let e = run(&reg, &mut ctx, json!({"path": "/nonexistent/dir/c.v"})).unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002");
    assert!(!std::path::Path::new(&out).exists());
}
