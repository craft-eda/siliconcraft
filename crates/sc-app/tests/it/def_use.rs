//! The `USE` of the nets and pins of a DEF file survives the commands and a checkpoint.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::fact::FactSet;
use craft_db::checkpoint::{CheckpointHash, read, write};
use craft_kernel::Ctx;
use serde_json::json;

use crate::timing_driven::{new_ctx, run, sclib, standard};

/// The flat sky130 design with a clock, a scan and a reset net and pins of several uses.
fn source() -> String {
    craft_testdata::SKY130_FLAT_DEF
        .replace(
            " - clk ( PIN clk ) ( f0 CLK ) ( f1 CLK ) ( f2 CLK ) ( f3 CLK ) ;",
            " - clk ( PIN clk ) ( f0 CLK ) ( f1 CLK ) ( f2 CLK ) ( f3 CLK ) + USE CLOCK ;",
        )
        .replace(
            " - d[0] ( PIN d[0] ) ( b0 A ) ;",
            " - d[0] ( PIN d[0] ) ( b0 A ) + USE SCAN ;",
        )
        .replace(
            " - d[1] ( PIN d[1] ) ( b1 A ) ;",
            " - d[1] ( PIN d[1] ) ( b1 A ) + USE RESET ;",
        )
        .replace(
            "- clk + NET clk + DIRECTION INPUT + USE SIGNAL",
            "- clk + NET clk + DIRECTION INPUT + USE CLOCK",
        )
        .replace(
            "- d[0] + NET d[0] + DIRECTION INPUT + USE SIGNAL",
            "- d[0] + NET d[0] + DIRECTION INPUT + USE SCAN",
        )
        .replace(
            "- d[1] + NET d[1] + DIRECTION INPUT + USE SIGNAL",
            "- d[1] + NET d[1] + DIRECTION INPUT",
        )
}

fn line<'a>(text: &'a str, start: &str) -> &'a str {
    text.lines()
        .find(|l| l.starts_with(start))
        .unwrap_or_else(|| panic!("no line {start}\n{text}"))
}

fn write_def(reg: &sc_app::Registry, ctx: &mut Ctx, out: &std::path::Path) -> String {
    run(
        reg,
        "io.write_def",
        ctx,
        json!({"out": out, "def_version": "5.8"}),
    )
    .unwrap();
    std::fs::read_to_string(out).unwrap()
}

fn read_def(reg: &sc_app::Registry, path: &std::path::Path) -> Ctx {
    let mut ctx = new_ctx();
    let mut t = ctx.db.begin();
    t.set_libs(craft_db::LibSet::load("tt", &[sclib(reg).to_owned()]).unwrap())
        .unwrap();
    let _ = t.commit("lib.load");
    run(reg, "io.read_placed_def", &mut ctx, json!({"def": path})).unwrap();
    ctx
}

#[test]
fn use_survives_read_write_and_a_checkpoint() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let def = dir.path().join("in.def");
    std::fs::write(&def, source()).unwrap();
    let mut ctx = read_def(&reg, &def);
    let first = write_def(&reg, &mut ctx, &dir.path().join("a.def"));
    assert!(line(&first, " - clk (").ends_with(" ) + USE CLOCK ;"));
    assert!(line(&first, " - d[0] (").ends_with(" ) + USE SCAN ;"));
    assert!(line(&first, " - d[1] (").ends_with(" ) + USE RESET ;"));
    assert!(line(&first, " - d[2] (").ends_with(" ) ;"));
    assert!(line(&first, " - clk +").contains("+ DIRECTION INPUT + USE CLOCK"));
    assert!(line(&first, " - d[0] +").contains("+ DIRECTION INPUT + USE SCAN"));
    assert!(!line(&first, " - d[1] +").contains("USE"));
    assert!(line(&first, " - q[0] +").contains("+ DIRECTION OUTPUT + USE SIGNAL"));

    // A checkpoint keeps the record.
    let cp = dir.path().join("x.sccp");
    write(
        &ctx.db,
        CheckpointHash::root(b"t"),
        "test",
        FactSet::new(),
        &cp,
    )
    .unwrap();
    let (db, _) = read(&cp, dir.path(), &sc_app::sections::section_registry()).unwrap();
    let mut loaded = Ctx::new(db);
    assert_eq!(
        write_def(&reg, &mut loaded, &dir.path().join("b.def")),
        first
    );

    // Read, write, read: the same text again.
    let def2 = dir.path().join("again.def");
    std::fs::write(&def2, &first).unwrap();
    let mut ctx2 = read_def(&reg, &def2);
    assert_eq!(write_def(&reg, &mut ctx2, &dir.path().join("c.def")), first);
}
