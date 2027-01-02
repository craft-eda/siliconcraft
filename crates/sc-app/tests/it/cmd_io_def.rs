//! The commands of `sc_cmd_io::def`, through the registry.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::command::CommandKind;
use craft_api::diag::{Diagnostic, Severity};
use craft_api::fact::{Fact, FactSet};
use craft_api::knob::Knobs;
use craft_db::Db;
use craft_kernel::Ctx;
use sc_libbuild::LibFitKnobs;
use serde_json::json;

use craft_cmd_base::BuildId;
use sc_app::Registry;
use sc_app::contract::check_contracts;
use sc_app::flow::Flow;

fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn ctx() -> Ctx {
    let mut ctx = Ctx::new(Db::new());
    for d in LibFitKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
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

/// The sclib of sky130 in `dir`, built once per call.
fn sclib(reg: &Registry, dir: &std::path::Path) -> String {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let out = dir.join("hd.sclib").display().to_string();
    let p = json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": out,
    });
    run(reg, "lib.build", &mut ctx(), p).unwrap();
    out
}

/// A session with the sky130 library loaded.
fn session(reg: &Registry, dir: &std::path::Path) -> Ctx {
    let lib = sclib(reg, dir);
    let mut ctx = ctx();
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

fn events(ctx: &mut Ctx) -> Vec<Diagnostic> {
    let (events, _) = ctx.env.events.take_sorted();
    events.into_iter().map(|(_, _, d)| d).collect()
}

fn write_file(dir: &std::path::Path, name: &str, text: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path.display().to_string()
}

/// A flat netlist for annotate mode: `u3` has a pin on the constant net, `u4` and `u5`
/// have no connections.
const FLAT_V: &str = "module top (a, y);\n  input a;\n  output y;\n  wire n;\n  \
    sky130_fd_sc_hd__inv_1 u1 (.A(a), .Y(n));\n  \
    sky130_fd_sc_hd__buf_1 u2 (.A(n), .X(y));\n  \
    sky130_fd_sc_hd__nand2_1 u3 (.A(n), .B(1'b1), .Y());\n  \
    sky130_fd_sc_hd__buf_1 u4 (.A(), .X());\n  \
    sky130_fd_sc_hd__buf_1 u5 (.A(), .X());\nendmodule\n";

/// The DEF of [`FLAT_V`] with `comps` as the components.
fn flat_def(comps: &str, count: u32) -> String {
    format!(
        "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN top ;\n\
         UNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 9200 5440 ) ;\n\
         ROW r0 unithd 0 0 N DO 20 BY 1 STEP 460 0 ;\n\
         COMPONENTS {count} ;\n{comps}END COMPONENTS\n\
         PINS 2 ;\n - a + NET a + DIRECTION INPUT ;\n - y + NET y + DIRECTION OUTPUT ;\nEND PINS\n\
         NETS 4 ;\n - a ( PIN a ) ( u1 A ) ;\n - n ( u1 Y ) ( u2 A ) ( u3 A ) ;\n \
         - y ( u2 X ) ( PIN y ) ;\n - tie1 ( u3 B ) ;\nEND NETS\nEND DESIGN\n"
    )
}

const FLAT_COMPS: &str = " - u1 sky130_fd_sc_hd__inv_1 + PLACED ( 0 0 ) N ;\n \
    - u2 sky130_fd_sc_hd__buf_1 + PLACED ( 1380 0 ) N ;\n \
    - u3 sky130_fd_sc_hd__nand2_1 + PLACED ( 2760 0 ) N ;\n \
    - u4 sky130_fd_sc_hd__buf_1 + PLACED ( 4140 0 ) N ;\n \
    - u5 sky130_fd_sc_hd__buf_1 + PLACED ( 5520 0 ) N ;\n";

/// A session with the flat netlist read.
fn flat_session(reg: &Registry, dir: &std::path::Path) -> Ctx {
    let mut ctx = session(reg, dir);
    let v = write_file(dir, "flat.v", FLAT_V);
    run(reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    let _ = events(&mut ctx);
    ctx
}

#[test]
fn def_contracts() {
    let reg = standard();
    let m = reg.command("io.read_def").unwrap().meta();
    assert_eq!(m.inputs, ["def"]);
    assert!(m.outputs.is_empty() && m.knobs.is_empty());
    assert_eq!(m.requires, [Fact::Library]);
    assert_eq!(m.provides, [Fact::Netlist, Fact::Floorplan]);
    assert_eq!(
        m.invalidates,
        [
            Fact::Placed,
            Fact::Legal,
            Fact::Parasitics,
            Fact::GlobalRouted
        ]
    );
    assert!(m.undoable);
    assert_eq!(m.kind, CommandKind::Mutation);
    let m = reg.command("io.read_placed_def").unwrap().meta();
    assert_eq!(m.inputs, ["def"]);
    assert!(m.outputs.is_empty() && m.knobs.is_empty());
    assert_eq!(m.requires, [Fact::Library]);
    assert_eq!(m.provides, [Fact::Netlist, Fact::Floorplan, Fact::Placed]);
    assert_eq!(
        m.invalidates,
        [Fact::Legal, Fact::Parasitics, Fact::GlobalRouted]
    );
    assert!(m.undoable);
    assert_eq!(m.kind, CommandKind::Mutation);
    let m = reg.command("io.write_def").unwrap().meta();
    assert!(m.inputs.is_empty() && m.knobs.is_empty());
    assert_eq!(m.outputs, ["out"]);
    assert_eq!(m.requires, [Fact::Netlist, Fact::Floorplan]);
    assert!(m.provides.is_empty() && m.invalidates.is_empty());
    assert_eq!(m.kind, CommandKind::Query);
    assert!(!m.undoable);
}

#[test]
fn facts_after_the_read_steps() {
    let reg = standard();
    let step = |path: &str, cmd: &str, params: &str| {
        format!("[[step]]\npath = \"{path}\"\ncommand = \"{cmd}\"\nparams = {params}\n")
    };
    let facts = |cmd: &str| {
        let text = [
            step("lib", "lib.load", "{ corner = \"tt\", sclib = [\"x\"] }"),
            step("def", cmd, "{ def = \"x.def\" }"),
        ]
        .concat();
        let flow = Flow::parse(&text, "f.toml", &reg).unwrap();
        check_contracts(&reg, &flow, &[1]).unwrap().out[1].unwrap()
    };
    let set = |fs: &[Fact]| fs.iter().copied().collect::<FactSet>();
    assert_eq!(
        facts("io.read_def"),
        set(&[Fact::Library, Fact::Netlist, Fact::Floorplan])
    );
    assert_eq!(
        facts("io.read_placed_def"),
        set(&[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed])
    );
}

#[test]
fn read_def_sky130_build() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let def = write_file(dir.path(), "s.def", craft_testdata::SKY130_SMALL_DEF);
    let r = run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap();
    assert_eq!(r["mode"], "build");
    assert_eq!(r["components"], 20);
    assert_eq!(r["nets"], 20);
    assert_eq!(r["unplaced"], 0);
    let stats = run(&reg, "db.stats", &mut ctx, json!({})).unwrap();
    assert_eq!(stats["insts"], 20);
    assert_eq!(stats["nets"], 20);
    let d = ctx.db.snapshot().design;
    assert!(d.top.is_some());
    assert_eq!(d.io_pins.len(), 7);
    // The file uses nothing that gives a note or a warning.
    let ev = events(&mut ctx);
    assert_eq!(ev.len(), 0, "{ev:#?}");
    // Undo takes the whole read back.
    ctx.db.undo().unwrap();
    assert!(ctx.db.snapshot().design.top.is_none());
    assert!(ctx.db.snapshot().design.libs.is_some());
}

#[test]
fn read_def_6_0_sky130_build() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let def = write_file(dir.path(), "s60.def", craft_testdata::SKY130_60_DEF);
    let r = run(&reg, "io.read_placed_def", &mut ctx, json!({"def": def})).unwrap();
    assert_eq!(r["mode"], "build");
    assert_eq!(r["components"], 3);
    // The three nets of NETS and VPWR, which only SPECIALNETS declares and which has
    // wiring.
    assert_eq!(r["nets"], 4);
    assert_eq!(r["unplaced"], 0);
    let d = ctx.db.snapshot().design;
    // The wiring: the VPWR rail (special) and two regular wires.
    assert_eq!(d.segs.len(), 3);
    let special = d
        .segs
        .kind
        .iter()
        .filter(|k| **k == craft_db::RouteKind::Special);
    assert_eq!(special.count(), 1);
    // The 6.0 pin shapes are absolute: each pin sits at the low corner of its shape.
    let at: Vec<_> = (0..d.io_pins.len())
        .map(|i| {
            let p = *d.io_pins.at.get(i);
            (p.x, p.y)
        })
        .collect();
    assert_eq!(at, [(160, 0), (1080, 0)]);
    // What the 6.0 file adds that the database does not hold is noted, never warned.
    let ev = events(&mut ctx);
    assert!(ev.iter().any(|e| e.code().as_str() == "DEF0003"), "{ev:#?}");
    assert!(
        ev.iter()
            .all(|e| e.severity() == craft_api::diag::Severity::Note),
        "{ev:#?}"
    );
}

#[test]
fn read_def_orfs_pins_build_and_round_trip() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut a = session(&reg, dir.path());
    let def = write_file(dir.path(), "orfs.def", craft_testdata::ORFS_PINS_DEF);
    let r = run(&reg, "io.read_def", &mut a, json!({"def": def})).unwrap();
    assert_eq!(r["mode"], "build");
    assert_eq!(r["components"], 2);
    let _ = events(&mut a);
    // One I/O pin per shape: three for each of VDD and VSS, one for each signal pin.
    let d = a.db.snapshot().design;
    let per_port: Vec<usize> = (0..d.ports.len())
        .map(|p| d.io_pins_of(craft_core::id::PortId::new(p)).len())
        .collect();
    assert_eq!(per_port, [3, 3, 1, 1]);
    let vdd = d.io_pins_of(craft_core::id::PortId::new(0));
    let ys: Vec<i32> = vdd
        .iter()
        .map(|io| d.io_pins.shape.get(io.raw()).lo.y)
        .collect();
    assert_eq!(ys, [-800, -28_000, -55_200]);
    // The writer gives them back as one port of three shapes; read again, equal.
    let out = dir.path().join("out.def").display().to_string();
    run(
        &reg,
        "io.write_def",
        &mut a,
        json!({"out": out, "def_version": "5.8"}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(
        text.contains(
            " - VDD + NET VDD + DIRECTION INOUT + USE POWER + LAYER met5 ( -243340 -800 ) ( 243340 800 ) + LAYER met5 ( -243340 -28000 ) ( 243340 -26400 ) + LAYER met5 ( -243340 -55200 ) ( 243340 -53600 ) + FIXED ( 248400 467840 ) N ;"
        ),
        "{text}"
    );
    let dir2 = tempfile::tempdir().unwrap();
    let mut b = session(&reg, dir2.path());
    run(&reg, "io.read_def", &mut b, json!({"def": out})).unwrap();
    assert!(a.db.snapshot().design.content_eq(&b.db.snapshot().design));
}

#[test]
fn read_placed_def_sky130_build() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let def = write_file(dir.path(), "s.def", craft_testdata::SKY130_SMALL_DEF);
    let r = run(&reg, "io.read_placed_def", &mut ctx, json!({"def": def})).unwrap();
    assert_eq!(r["mode"], "build");
    assert_eq!(r["components"], 20);
    assert_eq!(r["unplaced"], 0);
}

/// A row of a site the library does not have fails the read unless `unknown_site = "skip"`; with
/// it the design has no row, and the steps that need rows refuse it with their own code.
#[test]
fn rows_of_an_unknown_site_are_skipped_only_when_asked() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let text = flat_def(FLAT_COMPS, 5).replace("ROW r0 unithd", "ROW r0 othersite");
    let def = write_file(dir.path(), "f.def", &text);
    let mut ctx = flat_session(&reg, dir.path());
    let e = run(&reg, "io.read_placed_def", &mut ctx, json!({"def": def})).unwrap_err();
    assert_eq!(e.code().as_str(), "DEF0108");
    assert!(e.message.contains("othersite"), "{}", e.message);
    let _ = events(&mut ctx);
    let r = run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": def, "unknown_site": "skip"}),
    )
    .unwrap();
    assert_eq!(
        (r["mode"].as_str(), r["unplaced"].as_u64()),
        (Some("annotate"), Some(0))
    );
    let notes: Vec<Diagnostic> = events(&mut ctx)
        .into_iter()
        .filter(|d| d.code().as_str() == "DEF0146")
        .collect();
    assert_eq!(notes.len(), 1);
    assert_eq!(
        notes[0].message,
        "1 ROW statements name a site the library set does not have and are skipped: `othersite` 1"
    );
    let d = ctx.db.snapshot().design;
    assert_eq!((d.rows.len(), d.die.is_some()), (0, true));
    // The placement steps read their knobs: every knob at its default.
    for k in reg.knobs() {
        ctx.env.knobs.insert(k.name.clone(), k.default.clone());
    }
    for (cmd, p) in [
        ("place.legalize", json!({"scope": "all"})),
        ("place.check", json!({"require": "legal"})),
    ] {
        let e = run(&reg, cmd, &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0001", "{cmd}: {e:?}");
    }
}

#[test]
fn placed_def_rejects_unplaced() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = flat_session(&reg, dir.path());
    // `u4` is missing from COMPONENTS and `u5` is UNPLACED.
    let comps = FLAT_COMPS
        .replace(" - u4 sky130_fd_sc_hd__buf_1 + PLACED ( 4140 0 ) N ;\n", "")
        .replace(
            "u5 sky130_fd_sc_hd__buf_1 + PLACED ( 5520 0 ) N",
            "u5 sky130_fd_sc_hd__buf_1 + UNPLACED",
        );
    let def = write_file(dir.path(), "f.def", &flat_def(&comps, 4));
    let before = ctx.db.snapshot().design;
    let epoch = ctx.db.snapshot().epoch;
    let e = run(&reg, "io.read_placed_def", &mut ctx, json!({"def": def})).unwrap_err();
    assert_eq!(e.code().as_str(), "DEF0111");
    assert!(e.message.contains("2 instances"), "{}", e.message);
    // The message names the first of them.
    assert!(e.message.contains("`u4`") || e.message.contains("`u5`"));
    assert!(before.content_eq(&ctx.db.snapshot().design));
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    // The newest group is still the Verilog read: undo reverts it.
    ctx.db.undo().unwrap();
    assert!(ctx.db.snapshot().design.top.is_none());
    ctx.db.redo().unwrap();
    assert!(ctx.db.snapshot().design.top.is_some());
    let _ = events(&mut ctx);
    let r = run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap();
    assert_eq!(r["mode"], "annotate");
    assert_eq!(r["unplaced"], 2);
    assert_eq!(r["components"], 4);
    // Both `u4` (missing from the file) and `u5` (UNPLACED) are the unplaced ones.
    let d = ctx.db.snapshot().design;
    let mut unplaced: Vec<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.status.get(i) == craft_db::PlaceStatus::Unplaced)
        .map(|i| d.inst_name(i).into_owned())
        .collect();
    unplaced.sort();
    assert_eq!(unplaced, ["u4", "u5"]);
}

#[test]
fn placed_def_in_build_mode_rejects_an_unplaced_component() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let bad = craft_testdata::SKY130_SMALL_DEF.replace(
        "b3 sky130_fd_sc_hd__buf_1 + PLACED ( 5980 0 ) N",
        "b3 sky130_fd_sc_hd__buf_1 + UNPLACED",
    );
    let def = write_file(dir.path(), "u.def", &bad);
    let before = ctx.db.snapshot().design;
    let epoch = ctx.db.snapshot().epoch;
    let e = run(&reg, "io.read_placed_def", &mut ctx, json!({"def": def})).unwrap_err();
    assert_eq!(e.code().as_str(), "DEF0111");
    assert!(e.message.contains("1 instance is"), "{}", e.message);
    assert!(e.message.contains("`b3`"), "{}", e.message);
    assert!(before.content_eq(&ctx.db.snapshot().design));
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    ctx.db.undo().unwrap();
    assert!(ctx.db.snapshot().design.libs.is_none());
    ctx.db.redo().unwrap();
    // `io.read_def` takes the same file and counts the instance.
    let r = run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap();
    assert_eq!(r["mode"], "build");
    assert_eq!(r["components"], 20);
    assert_eq!(r["unplaced"], 1);
}

#[test]
fn annotate_with_constant_nets_and_notes() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = flat_session(&reg, dir.path());
    let netlist = ctx.db.snapshot().design;
    let nets_before = netlist.nets.len();
    let def = write_file(dir.path(), "f.def", &flat_def(FLAT_COMPS, 5));
    let r = run(&reg, "io.read_placed_def", &mut ctx, json!({"def": def})).unwrap();
    assert_eq!(r["mode"], "annotate");
    assert_eq!(r["components"], 5);
    assert_eq!(r["unplaced"], 0);
    let d = ctx.db.snapshot().design;
    assert_eq!(d.nets.len(), nets_before);
    assert_eq!(d.io_pins.len(), 2);
    // The tie net of the file is skipped with a note that reaches the step.
    let ev = events(&mut ctx);
    assert!(ev.iter().any(|e| e.code().as_str() == "DEF0123"), "{ev:#?}");
    assert!(ev.iter().all(|e| e.severity() != Severity::Error));
}

#[test]
fn failed_read_commits_nothing() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = flat_session(&reg, dir.path());
    let before = ctx.db.snapshot().design;
    let epoch = ctx.db.snapshot().epoch;
    let mut fails = |name: &str, text: &str, code: &str| {
        let def = write_file(dir.path(), name, text);
        for cmd in ["io.read_def", "io.read_placed_def"] {
            let e = run(&reg, cmd, &mut ctx, json!({"def": def})).unwrap_err();
            assert_eq!(e.severity(), Severity::Error);
            assert_eq!(e.code().as_str(), code, "{e:?}");
            assert!(before.content_eq(&ctx.db.snapshot().design));
            assert_eq!(ctx.db.snapshot().epoch, epoch);
        }
    };
    fails("syntax.def", "VERSION 5.8 ;\nDESIGN top\n", "DEF0001");
    // A wrong design name stops annotate mode.
    let wrong = flat_def(FLAT_COMPS, 5).replace("DESIGN top", "DESIGN other");
    fails("wrong.def", &wrong, "DEF0115");
    // A missing file is IO0002.
    let e = run(
        &reg,
        "io.read_def",
        &mut ctx,
        json!({"def": dir.path().join("none.def").display().to_string()}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002");
    assert!(before.content_eq(&ctx.db.snapshot().design));
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    // Nothing was committed: the newest group is the Verilog read.
    ctx.db.undo().unwrap();
    assert!(ctx.db.snapshot().design.top.is_none());
}

#[test]
fn failed_build_read_leaves_the_library_only_design() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let before = ctx.db.snapshot().design;
    let epoch = ctx.db.snapshot().epoch;
    let bad = craft_testdata::SKY130_SMALL_DEF.replace("buf_1 + PLACED", "nope_1 + PLACED");
    let def = write_file(dir.path(), "bad.def", &bad);
    let e = run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap_err();
    assert_eq!(e.severity(), Severity::Error);
    assert!(before.content_eq(&ctx.db.snapshot().design));
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    ctx.db.undo().unwrap();
    assert!(ctx.db.snapshot().design.libs.is_none());
    ctx.db.redo().unwrap();
    // The design is still empty, so a good read works.
    let good = write_file(dir.path(), "s.def", craft_testdata::SKY130_SMALL_DEF);
    run(&reg, "io.read_def", &mut ctx, json!({"def": good})).unwrap();
}

#[test]
fn second_read_is_def0121() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let def = write_file(dir.path(), "s.def", craft_testdata::SKY130_SMALL_DEF);
    run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap();
    let before = ctx.db.snapshot().design;
    let epoch = ctx.db.snapshot().epoch;
    let e = run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap_err();
    assert_eq!(e.code().as_str(), "DEF0121");
    assert!(before.content_eq(&ctx.db.snapshot().design));
    assert_eq!(ctx.db.snapshot().epoch, epoch);
}

#[test]
fn write_def_round_trip_sky130() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut a = session(&reg, dir.path());
    let def = write_file(dir.path(), "s.def", craft_testdata::SKY130_SMALL_DEF);
    run(&reg, "io.read_def", &mut a, json!({"def": def})).unwrap();
    let _ = events(&mut a);
    let out = dir.path().join("out.def").display().to_string();
    let w = run(
        &reg,
        "io.write_def",
        &mut a,
        json!({"out": out, "def_version": "5.8"}),
    )
    .unwrap();
    assert_eq!(w["out"], json!(out));
    // DEF 5.8 carries everything of this design, so there are no notes.
    let ev = events(&mut a);
    assert_eq!(ev.len(), 0, "{ev:#?}");
    let dir2 = tempfile::tempdir().unwrap();
    let mut b = session(&reg, dir2.path());
    run(&reg, "io.read_placed_def", &mut b, json!({"def": out})).unwrap();
    assert!(a.db.snapshot().design.content_eq(&b.db.snapshot().design));
    // The same bytes every time, and from either session.
    let again = dir.path().join("again.def").display().to_string();
    let args = |o: &str| json!({"out": o, "def_version": "5.8"});
    run(&reg, "io.write_def", &mut a, args(&again)).unwrap();
    let out_b = dir2.path().join("out.def").display().to_string();
    run(&reg, "io.write_def", &mut b, args(&out_b)).unwrap();
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(bytes, std::fs::read(&again).unwrap());
    assert_eq!(bytes, std::fs::read(&out_b).unwrap());
    // The writer is a query: nothing was committed.
    assert!(b.db.snapshot().design.content_eq(&a.db.snapshot().design));
}

#[test]
fn write_def_6_0_reads_back() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut a = session(&reg, dir.path());
    let def = write_file(dir.path(), "s.def", craft_testdata::SKY130_SMALL_DEF);
    run(&reg, "io.read_def", &mut a, json!({"def": def})).unwrap();
    let _ = events(&mut a);
    let out = dir.path().join("out60.def").display().to_string();
    run(
        &reg,
        "io.write_def",
        &mut a,
        json!({"out": out, "def_version": "6.0"}),
    )
    .unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.starts_with("VERSION 6.0 ;"), "{text}");
    // The pin shapes of the file do not start at (0, 0), so 6.0 reports the split of
    // every pin. The note reaches the step with its count.
    let ev = events(&mut a);
    assert_eq!(ev.len(), 1, "{ev:#?}");
    assert_eq!(ev[0].code().as_str(), "DEF0215");
    assert_eq!(ev[0].severity(), Severity::Note);
    assert_eq!(ev[0].payload["count"], 7);
    let dir2 = tempfile::tempdir().unwrap();
    let mut b = session(&reg, dir2.path());
    let r = run(&reg, "io.read_def", &mut b, json!({"def": out})).unwrap();
    assert_eq!(r["components"], 20);
    assert_eq!(r["nets"], 20);
    assert_eq!(b.db.snapshot().design.io_pins.len(), 7);
}

#[test]
fn write_def_params_and_errors() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let def = write_file(dir.path(), "s.def", craft_testdata::SKY130_SMALL_DEF);
    run(&reg, "io.read_def", &mut ctx, json!({"def": def})).unwrap();
    let out = dir.path().join("o.def").display().to_string();
    // The version is required and only 5.8 and 6.0 exist.
    for p in [
        json!({"out": out}),
        json!({"out": out, "def_version": "5.7"}),
        json!({"out": out, "def_version": 5.8}),
        json!({"out": out, "def_version": "5.8", "extra": 1}),
    ] {
        let e = run(&reg, "io.write_def", &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "API0001", "{e:?}");
    }
    assert!(!std::path::Path::new(&out).exists());
    // An unwritable path is IO0002.
    let e = run(
        &reg,
        "io.write_def",
        &mut ctx,
        json!({"out": dir.path().join("no/dir/o.def").display().to_string(), "def_version": "5.8"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002");
    // A design without a netlist is a writer error.
    let mut empty = session(&reg, dir.path());
    let e = run(
        &reg,
        "io.write_def",
        &mut empty,
        json!({"out": out, "def_version": "5.8"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "DEF0207");
}
