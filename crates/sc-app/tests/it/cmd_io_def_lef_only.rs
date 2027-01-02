//! `io.read_def` with a library built from LEF files alone, on synthetic files: plain and gzip.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::io::Write as _;
use std::path::Path;

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_cmd_base::BuildId;
use craft_db::Db;
use craft_kernel::Ctx;
use sc_app::Registry;
use sc_libbuild::LibFitKnobs;
use serde_json::{Value, json};

fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn run(reg: &Registry, ctx: &mut Ctx, id: &str, p: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

/// The codes emitted since the last call.
fn codes(ctx: &mut Ctx) -> Vec<String> {
    let (events, _) = ctx.env.events.take_sorted();
    events
        .into_iter()
        .map(|(_, _, d)| d.code().as_str().to_owned())
        .collect()
}

/// A session with the library of the two-mask test technology, built with no Liberty file.
fn session(reg: &Registry, dir: &Path) -> Ctx {
    let lef = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../sc-io/testdata/lef/synth");
    let mut ctx = Ctx::new(Db::new());
    for d in LibFitKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    let out = dir.join("lef.sclib").display().to_string();
    let p = json!({
        "tech_lef": lef.join("two_mask_tech.lef"),
        "cell_lefs": [lef.join("two_mask_cells.lef")],
        "out": out,
    });
    run(reg, &mut ctx, "lib.build", p).unwrap();
    assert!(codes(&mut ctx).contains(&"LB0173".to_owned()));
    let p = json!({"corner": "geometry", "sclib": [out]});
    run(reg, &mut ctx, "lib.load", p).unwrap();
    let _ = codes(&mut ctx);
    ctx
}

/// A placed and routed design of two cells.
const DEF: &str = "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN top ;\n\
    UNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 2000 1000 ) ;\n\
    ROW r0 unit 0 0 N DO 10 BY 1 STEP 200 0 ;\n\
    COMPONENTS 2 ;\n - u1 fixed + PLACED ( 0 0 ) N ;\n - u2 free + PLACED ( 800 0 ) N ;\nEND COMPONENTS\n\
    NETS 1 ;\n - n ( u1 Y ) ( u2 A ) + ROUTED m3 ( 300 500 ) ( 900 500 ) ;\nEND NETS\n\
    END DESIGN\n";

#[test]
fn a_def_loads_with_a_library_from_lef_alone() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let def = dir.path().join("top.def");
    std::fs::write(&def, DEF).unwrap();
    let out = run(&reg, &mut ctx, "io.read_placed_def", json!({"def": def})).unwrap();
    assert_eq!(out["components"], 2);
    let snap = ctx.db.snapshot();
    assert_eq!(snap.design.segs.len(), 1);
}

fn gz(text: &str) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(text.as_bytes()).unwrap();
    e.finish().unwrap()
}

#[test]
fn a_gzip_def_is_read_as_its_text() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut plain = session(&reg, dir.path());
    let mut packed = session(&reg, dir.path());
    // The names say nothing: the first bytes do.
    let (a, b) = (dir.path().join("a.def.gz"), dir.path().join("b.def"));
    std::fs::write(&a, DEF).unwrap();
    std::fs::write(&b, gz(DEF)).unwrap();
    run(&reg, &mut plain, "io.read_def", json!({"def": a})).unwrap();
    run(&reg, &mut packed, "io.read_def", json!({"def": b})).unwrap();
    let (p, q) = (plain.db.snapshot(), packed.db.snapshot());
    assert_eq!(p.design.segs.len(), 1);
    assert!(p.design.content_eq(&q.design));
}

#[test]
fn a_damaged_gzip_def_is_an_error() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let def = dir.path().join("top.def.gz");
    let mut bytes = gz(DEF);
    bytes.truncate(bytes.len() - 6);
    std::fs::write(&def, bytes).unwrap();
    let e = run(&reg, &mut ctx, "io.read_def", json!({"def": def})).unwrap_err();
    assert_eq!(e.code().as_str(), "DEF0150");
    assert!(e.message.contains("top.def.gz"), "{}", e.message);
    assert_eq!(ctx.db.snapshot().design.insts.len(), 0);
}
