//! The commands of `sc_cmd_io::verilog`, through the registry.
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
use sc_app::flow::Flow;
use sc_app::prepare::{RunOptions, prepare};

fn build() -> BuildId {
    BuildId::from_parts("0.0.0", None, false)
}

fn standard() -> Registry {
    Registry::standard(&build()).unwrap()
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

/// Writes the test netlist into `dir` and returns its path.
fn netlist_path(dir: &std::path::Path) -> String {
    let path = dir.join("sky130_small.v");
    std::fs::write(&path, craft_testdata::SKY130_SMALL_V).unwrap();
    path.display().to_string()
}

/// A session with the sky130 library built and loaded.
fn session(reg: &Registry, dir: &std::path::Path) -> Ctx {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let sclib = dir.join("hd.sclib").display().to_string();
    let mut ctx = ctx();
    let p = json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": sclib,
    });
    run(reg, "lib.build", &mut ctx, p).unwrap();
    run(
        reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib]}),
    )
    .unwrap();
    // The notes of the library build are not the subject of the tests.
    let _ = ctx.env.events.take_sorted();
    ctx
}

fn events(ctx: &mut Ctx) -> Vec<Diagnostic> {
    let (events, _) = ctx.env.events.take_sorted();
    events.into_iter().map(|(_, _, d)| d).collect()
}

#[test]
fn read_verilog_contract() {
    let reg = standard();
    let m = reg.command("io.read_verilog").unwrap().meta();
    assert_eq!(m.inputs, ["files"]);
    assert!(m.outputs.is_empty() && m.knobs.is_empty());
    assert_eq!(m.requires, [Fact::Library]);
    assert_eq!(m.provides, [Fact::Netlist]);
    assert_eq!(m.invalidates, []);
    assert!(m.undoable);
    assert_eq!(m.kind, CommandKind::Mutation);
}

#[test]
fn write_verilog_contract() {
    let reg = standard();
    let m = reg.command("io.write_verilog").unwrap().meta();
    assert!(m.inputs.is_empty() && m.knobs.is_empty());
    assert_eq!(m.outputs, ["out"]);
    assert_eq!(m.requires, [Fact::Netlist]);
    assert!(m.provides.is_empty() && m.invalidates.is_empty());
    assert_eq!(m.kind, CommandKind::Query);
}

#[test]
fn read_verilog_without_library_fails_contract() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.v");
    std::fs::write(&a, "module m (); endmodule\n").unwrap();
    let text = format!(
        "[[step]]\npath = \"read\"\ncommand = \"io.read_verilog\"\n\
         params = {{ files = [{:?}] }}\n",
        a.display().to_string()
    );
    let flow = Flow::parse(&text, "f.toml", &reg).unwrap();
    let opts = RunOptions {
        from: None,
        to: None,
        set: Vec::new(),
        hermetic: false,
        python: false,
        build: build(),
        workers: craft_worker::Workers::default(),
    };
    let e = prepare(&reg, &flow, &opts).err().unwrap();
    assert_eq!(e.code().as_str(), "APP0701");
    assert!(e.message.contains("library"), "{}", e.message);
}

#[test]
fn read_verilog_sky130() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let r = run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [netlist_path(dir.path())]}),
    )
    .unwrap();
    assert_eq!(r["top"], "top");
    assert_eq!(r["modules"], 2);
    assert_eq!(r["insts"], 20);
    let stats = run(&reg, "db.stats", &mut ctx, json!({})).unwrap();
    assert_eq!(stats["modules"], r["modules"]);
    assert_eq!(stats["insts"], r["insts"]);
    // Nets: the constant nets are rows of the count.
    assert_eq!(stats["nets"], r["nets"]);
    let d = ctx.db.snapshot().design;
    assert!(d.top.is_some());
}

fn gz(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(bytes).unwrap();
    e.finish().unwrap()
}

/// A gzip netlist, found by its first bytes and not its name, loads the design of its text; a
/// damaged one is `VLG0122` and loads nothing.
#[test]
fn a_gzip_netlist_is_read_as_its_text() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let plain = netlist_path(dir.path());
    let text = std::fs::read(&plain).unwrap();
    let packed = dir.path().join("packed.v");
    std::fs::write(&packed, gz(&text)).unwrap();
    let mut a = session(&reg, dir.path());
    let mut b = session(&reg, dir.path());
    let ra = run(&reg, "io.read_verilog", &mut a, json!({"files": [plain]})).unwrap();
    let rb = run(&reg, "io.read_verilog", &mut b, json!({"files": [packed]})).unwrap();
    assert_eq!(ra, rb);
    assert!(a.db.snapshot().design.content_eq(&b.db.snapshot().design));

    let mut cut = gz(&text);
    cut.truncate(cut.len() - 6);
    let damaged = dir.path().join("damaged.v");
    std::fs::write(&damaged, cut).unwrap();
    let mut c = session(&reg, dir.path());
    let e = run(&reg, "io.read_verilog", &mut c, json!({"files": [damaged]})).unwrap_err();
    assert_eq!(e.code().as_str(), "VLG0122", "{e:?}");
    assert!(c.db.snapshot().design.top.is_none());
}

#[test]
fn write_verilog_round_trip_sky130() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut a = session(&reg, dir.path());
    run(
        &reg,
        "io.read_verilog",
        &mut a,
        json!({"files": [netlist_path(dir.path())]}),
    )
    .unwrap();
    let out = dir.path().join("out.v").display().to_string();
    let w = run(
        &reg,
        "io.write_verilog",
        &mut a,
        json!({"out": out, "hierarchy": "stored"}),
    )
    .unwrap();
    assert_eq!(w["out"], json!(out));
    assert_eq!(w["modules"], 2);
    let dir2 = tempfile::tempdir().unwrap();
    let mut b = session(&reg, dir2.path());
    run(&reg, "io.read_verilog", &mut b, json!({"files": [out]})).unwrap();
    assert!(a.db.snapshot().design.content_eq(&b.db.snapshot().design));
    // The text is the same bytes every time, and from either session.
    let again = dir.path().join("again.v").display().to_string();
    run(
        &reg,
        "io.write_verilog",
        &mut a,
        json!({"out": again, "hierarchy": "stored"}),
    )
    .unwrap();
    let out_b = dir2.path().join("out.v").display().to_string();
    run(
        &reg,
        "io.write_verilog",
        &mut b,
        json!({"out": out_b, "hierarchy": "stored"}),
    )
    .unwrap();
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(bytes, std::fs::read(&again).unwrap());
    assert_eq!(bytes, std::fs::read(&out_b).unwrap());
}

#[test]
fn write_verilog_round_trip_keeps_the_top_only_with_top() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut first = session(&reg, dir.path());
    run(
        &reg,
        "io.read_verilog",
        &mut first,
        json!({"files": [netlist_path(dir.path())], "top": "stage"}),
    )
    .unwrap();
    let out = dir.path().join("out.v").display().to_string();
    let written = run(
        &reg,
        "io.write_verilog",
        &mut first,
        json!({"out": out, "hierarchy": "stored"}),
    )
    .unwrap();
    assert_eq!(written["top"], "stage");
    let read_back = |top: Option<&str>| {
        let dir2 = tempfile::tempdir().unwrap();
        let mut other = session(&reg, dir2.path());
        let mut params = json!({"files": [out.clone()]});
        if let Some(t) = top {
            params["top"] = json!(t);
        }
        run(&reg, "io.read_verilog", &mut other, params).unwrap();
        let design = other.db.snapshot().design;
        drop(dir2);
        design
    };
    let same = read_back(Some("stage"));
    assert!(first.db.snapshot().design.content_eq(&same));
    let other = read_back(None);
    assert!(!first.db.snapshot().design.content_eq(&other));
}

#[test]
fn failed_read_leaves_the_design_untouched() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let before = ctx.db.snapshot().design;
    let epoch = ctx.db.snapshot().epoch;
    let bad = dir.path().join("bad.v");
    std::fs::write(
        &bad,
        "module m (a); input a; no_such_cell u (.A(a)); endmodule\n",
    )
    .unwrap();
    let e = run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [bad.display().to_string()]}),
    )
    .unwrap_err();
    assert_eq!(e.severity(), Severity::Error);
    assert!(e.code().as_str().starts_with("VLG01"), "{e:?}");
    assert!(before.content_eq(&ctx.db.snapshot().design));
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    // A syntax error is also a failed read.
    std::fs::write(&bad, "module m (a;\n").unwrap();
    let e = run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [bad.display().to_string()]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "VLG0001");
    assert!(before.content_eq(&ctx.db.snapshot().design));
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    // Nothing was committed, so the newest group is still `lib.load`: undo reverts it.
    ctx.db.undo().unwrap();
    assert!(ctx.db.snapshot().design.libs.is_none());
    ctx.db.redo().unwrap();
    assert!(ctx.db.snapshot().design.libs.is_some());
    // The design is still empty, so a good read works.
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [netlist_path(dir.path())]}),
    )
    .unwrap();
}

#[test]
fn second_read_is_vlg0109() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let p = json!({"files": [netlist_path(dir.path())]});
    run(&reg, "io.read_verilog", &mut ctx, p.clone()).unwrap();
    let before = ctx.db.snapshot().design;
    let e = run(&reg, "io.read_verilog", &mut ctx, p).unwrap_err();
    assert_eq!(e.code().as_str(), "VLG0109");
    assert!(before.content_eq(&ctx.db.snapshot().design));
}

#[test]
fn missing_file_is_io0002_and_every_one_is_reported() {
    let reg = standard();
    let mut ctx = ctx();
    let p = json!({"files": ["/nonexistent/a.v", "/nonexistent/b.v"]});
    let e = run(&reg, "io.read_verilog", &mut ctx, p).unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002");
    let rest = events(&mut ctx);
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].code().as_str(), "IO0002");
}

#[test]
fn all_errors_reach_the_step_with_spans() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let bad = dir.path().join("bad.v");
    std::fs::write(
        &bad,
        "module m (a); input a; no_cell_1 u1 (.A(a)); no_cell_2 u2 (.A(a)); endmodule\n",
    )
    .unwrap();
    let first = run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [bad.display().to_string()]}),
    )
    .unwrap_err();
    let rest = events(&mut ctx);
    let errors: Vec<_> = std::iter::once(&first)
        .chain(rest.iter())
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert!(errors.len() >= 2, "{errors:?}");
    assert!(errors.iter().all(|d| !d.locations.is_empty()), "{errors:?}");
}

#[test]
fn notes_and_warnings_are_emitted_on_success() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let f = dir.path().join("n.v");
    std::fs::write(
        &f,
        "(* keep *) module m (a, y); input a; output y;\n\
         sky130_fd_sc_hd__inv_1 u (.A(a), .Y(y)); endmodule\n",
    )
    .unwrap();
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [f.display().to_string()]}),
    )
    .unwrap();
    let got = events(&mut ctx);
    assert!(
        got.iter().any(|d| d.severity() == Severity::Note),
        "{got:?}"
    );
    assert!(
        got.iter().all(|d| d.code().as_str().starts_with("VLG")),
        "{got:?}"
    );
    assert!(got.iter().all(|d| d.severity() != Severity::Error));
    assert!(got.iter().all(|d| !d.locations.is_empty()), "{got:?}");
}

#[test]
fn read_verilog_top_param_and_unknown_param() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let r = run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [netlist_path(dir.path())], "top": "stage"}),
    )
    .unwrap();
    assert_eq!(r["top"], "stage");
    let e = run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [], "x": 1}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "API0001");
}

#[test]
fn write_verilog_errors() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = ctx();
    let out = dir.path().join("o.v").display().to_string();
    let e = run(
        &reg,
        "io.write_verilog",
        &mut ctx,
        json!({"out": out, "hierarchy": "stored"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "VLG0201");
    assert!(!std::path::Path::new(&out).exists());
    let mut c = session(&reg, dir.path());
    run(
        &reg,
        "io.read_verilog",
        &mut c,
        json!({"files": [netlist_path(dir.path())]}),
    )
    .unwrap();
    let e = run(
        &reg,
        "io.write_verilog",
        &mut c,
        json!({"out": "/nonexistent/dir/o.v", "hierarchy": "stored"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002");
}
