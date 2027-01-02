//! The commands of `sc_cmd_io::bookshelf`, through the registry.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use craft_api::diag::{Diagnostic, Severity};
use craft_api::fact::{Fact, FactSet};
use craft_api::knob::{KnobValue, Knobs};
use craft_core::geom::{Orient, Point};
use craft_db::checkpoint::CheckpointHash;
use craft_db::{Db, PlaceStatus};
use craft_kernel::Ctx;
use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
use serde_json::{Value, json};

use craft_cmd_base::BuildId;
use craft_cmd_base::parse_set;
use sc_app::Registry;
use sc_app::config::step_hashes;
use sc_app::flow::Flow;
use sc_app::resolve::resolve;

fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn ctx() -> Ctx {
    let mut ctx = Ctx::new(Db::new());
    for d in LibFitKnobs::defs()
        .into_iter()
        .chain(LibSyntheticKnobs::defs())
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx
}

fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

/// The files of the tiny design, copied into `dir`.
fn copy_tiny(dir: &Path) {
    for e in std::fs::read_dir(craft_testdata::bookshelf_tiny()).unwrap() {
        let p = e.unwrap().path();
        std::fs::copy(&p, dir.join(p.file_name().unwrap())).unwrap();
    }
}

fn read_params(dir: &Path, sclib: &str) -> Value {
    let f = |ext: &str| dir.join(format!("tiny.{ext}")).display().to_string();
    json!({
        "nodes": f("nodes"), "nets": f("nets"), "pl": f("pl"), "scl": f("scl"),
        "wts": f("wts"), "sclib": dir.join(sclib).display().to_string(),
    })
}

fn diags(ctx: &mut Ctx) -> Vec<Diagnostic> {
    ctx.env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .collect()
}

fn codes(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|d| d.code().as_str()).collect()
}

fn body_digest(path: &Path) -> String {
    let mut f = std::fs::File::open(path).unwrap();
    let d = craft_db::library::format::body_digest(&mut f)
        .unwrap()
        .unwrap();
    format!("blake3:{}", blake3::Hash::from_bytes(d).to_hex())
}

#[test]
fn bookshelf_contracts() {
    let reg = standard();
    let m = reg.command("io.read_bookshelf").unwrap().meta();
    assert_eq!(m.kind, craft_api::command::CommandKind::Mutation);
    assert!(m.undoable);
    assert_eq!(m.stability, craft_api::command::Stability::Experimental);
    assert_eq!(m.knobs, ["lib.synthetic"]);
    assert_eq!(m.inputs, ["nodes", "nets", "pl", "scl", "wts"]);
    assert_eq!(m.outputs, ["sclib"]);
    assert!(m.requires.is_empty() && m.invalidates.is_empty());
    assert_eq!(
        m.provides,
        [Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed]
    );
    let m = reg.command("io.write_bookshelf").unwrap().meta();
    assert_eq!(m.kind, craft_api::command::CommandKind::Query);
    assert!(!m.undoable);
    assert_eq!(m.stability, craft_api::command::Stability::Experimental);
    assert!(m.knobs.is_empty() && m.inputs.is_empty());
    assert_eq!(m.outputs, ["aux", "nodes", "nets", "pl", "scl"]);
    assert_eq!(m.requires, [Fact::Netlist, Fact::Floorplan]);
    assert!(m.provides.is_empty() && m.invalidates.is_empty());
}

#[test]
fn read_bookshelf_tiny() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    copy_tiny(dir.path());
    let mut ctx = ctx();
    let r = run(
        &reg,
        "io.read_bookshelf",
        &mut ctx,
        read_params(dir.path(), "b.sclib"),
    )
    .unwrap();
    assert_eq!(r["top"], "tiny");
    assert_eq!(
        (
            r["nodes"].clone(),
            r["terminals"].clone(),
            r["nets"].clone()
        ),
        (json!(10), json!(2), json!(8))
    );
    assert_eq!(
        (r["pins"].clone(), r["rows"].clone()),
        (json!(19), json!(5))
    );
    let lib = dir.path().join("b.sclib");
    assert!(lib.exists());
    assert_eq!(r["library"], body_digest(&lib));
    let d = ctx.db.snapshot().design;
    // Facts: library, netlist, floorplan, placed.
    assert!(d.libs.is_some());
    assert_eq!((d.insts.len(), d.nets.len(), d.rows.len()), (10, 8, 5));
    assert!(d.top.is_some() && d.die.is_some());
    let libs = d.libs.as_ref().unwrap();
    assert_eq!(libs.corner, "bookshelf");
    assert_eq!(libs.libs[0].path, lib.display().to_string());
    // The loader notes reach the step as diagnostics.
    assert!(codes(&diags(&mut ctx)).contains(&"BKS0107"));
}

#[test]
fn read_bookshelf_without_wts() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    copy_tiny(dir.path());
    let mut p = read_params(dir.path(), "b.sclib");
    p.as_object_mut().unwrap().remove("wts");
    let mut ctx = ctx();
    run(&reg, "io.read_bookshelf", &mut ctx, p).unwrap();
    assert_eq!(ctx.db.snapshot().design.insts.len(), 10);
}

#[test]
fn read_bookshelf_knobs_reach_the_library() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    copy_tiny(dir.path());
    let mut one = ctx();
    let a = run(
        &reg,
        "io.read_bookshelf",
        &mut one,
        read_params(dir.path(), "a.sclib"),
    )
    .unwrap();
    let mut two = ctx();
    two.env
        .knobs
        .insert("lib.synthetic.scale".to_owned(), KnobValue::Int(2));
    let b = run(
        &reg,
        "io.read_bookshelf",
        &mut two,
        read_params(dir.path(), "b.sclib"),
    )
    .unwrap();
    assert_ne!(a["library"], b["library"]);
    let snap = two.db.snapshot();
    let libs = snap.design.libs.as_ref().unwrap();
    assert_eq!(libs.libs[0].library.dbu_per_micron, 2);
}

fn hash_of(reg: &Registry, text: &str, set: &[&str]) -> CheckpointHash {
    let flow = Flow::parse(text, "f.toml", reg).unwrap();
    let set: Vec<_> = set.iter().map(|s| parse_set(s).unwrap()).collect();
    let res = resolve(reg, &flow, &set).unwrap();
    step_hashes(reg, &flow, &res, &[0]).unwrap().hashes[0].unwrap()
}

fn flow_text(dir: &Path) -> String {
    let p = read_params(dir, "b.sclib");
    let mut out =
        String::from("[[step]]\npath = \"read\"\ncommand = \"io.read_bookshelf\"\n[step.params]\n");
    for (k, v) in p.as_object().unwrap() {
        let _ = writeln!(out, "{k} = {v}");
    }
    out
}

#[test]
fn read_bookshelf_step_hash_covers_files() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    copy_tiny(dir.path());
    let text = flow_text(dir.path());
    let base = hash_of(&reg, &text, &[]);
    assert_eq!(base, hash_of(&reg, &text, &[]));
    // The synthetic knobs are in the hash.
    assert_ne!(base, hash_of(&reg, &text, &["lib.synthetic.scale=2"]));
    assert_ne!(
        base,
        hash_of(&reg, &text, &["lib.synthetic.unit_delay_ps=2.0"])
    );
    for ext in ["pl", "nodes", "nets", "scl", "wts"] {
        let path = dir.path().join(format!("tiny.{ext}"));
        let old = std::fs::read(&path).unwrap();
        let mut bytes = old.clone();
        bytes.push(b'\n');
        std::fs::write(&path, bytes).unwrap();
        assert_ne!(base, hash_of(&reg, &text, &[]), "{ext}");
        std::fs::write(&path, old).unwrap();
    }
    assert_eq!(base, hash_of(&reg, &text, &[]));
}

#[test]
fn failed_read_leaves_the_design_untouched() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    copy_tiny(dir.path());
    // A node that .nodes does not list.
    let nets = dir.path().join("tiny.nets");
    let text = std::fs::read_to_string(&nets)
        .unwrap()
        .replace("a7 I : 1 0", "zz I : 1 0");
    std::fs::write(&nets, text).unwrap();
    let mut ctx = ctx();
    let epoch = ctx.db.snapshot().epoch;
    let e = run(
        &reg,
        "io.read_bookshelf",
        &mut ctx,
        read_params(dir.path(), "b.sclib"),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "BKS0101");
    let snap = ctx.db.snapshot();
    assert_eq!(snap.epoch, epoch);
    assert!(snap.design.libs.is_none() && snap.design.insts.is_empty());
    assert!(snap.design.top.is_none());
    assert!(!dir.path().join("b.sclib").exists());
}

#[test]
fn second_read_fails_and_keeps_the_first() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    copy_tiny(dir.path());
    let mut ctx = ctx();
    run(
        &reg,
        "io.read_bookshelf",
        &mut ctx,
        read_params(dir.path(), "a.sclib"),
    )
    .unwrap();
    let before = ctx.db.snapshot();
    let e = run(
        &reg,
        "io.read_bookshelf",
        &mut ctx,
        read_params(dir.path(), "b.sclib"),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "BKS0106");
    let after = ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    assert!(before.design.content_eq(&after.design));
    assert!(!dir.path().join("b.sclib").exists());
}

#[test]
fn nodes_path_without_a_file_stem_is_bks0117() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    copy_tiny(dir.path());
    let mut p = read_params(dir.path(), "a.sclib");
    p["nodes"] = json!("..");
    let mut ctx = ctx();
    let e = run(&reg, "io.read_bookshelf", &mut ctx, p).unwrap_err();
    assert_eq!(e.code().as_str(), "BKS0117");
    assert!(e.message.contains("`..` has no file stem"), "{}", e.message);
}

#[test]
fn rowless_design_gets_the_bks0115_note() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    copy_tiny(dir.path());
    std::fs::write(dir.path().join("tiny.scl"), "UCLA scl 1.0\n\nNumRows : 0\n").unwrap();
    let mut ctx = ctx();
    let r = run(
        &reg,
        "io.read_bookshelf",
        &mut ctx,
        read_params(dir.path(), "b.sclib"),
    )
    .unwrap();
    assert_eq!(r["rows"], 0);
    let found = diags(&mut ctx);
    let note = found
        .iter()
        .find(|d| d.code().as_str() == "BKS0115")
        .unwrap();
    assert_eq!(note.severity(), Severity::Note);
    assert_eq!(codes(&found).iter().filter(|c| **c == "BKS0115").count(), 1);
    assert!(ctx.db.snapshot().design.die.is_none());
    // A design with rows has no such note.
    let mut with_rows = self::ctx();
    let other = tempfile::tempdir().unwrap();
    copy_tiny(other.path());
    run(
        &reg,
        "io.read_bookshelf",
        &mut with_rows,
        read_params(other.path(), "b.sclib"),
    )
    .unwrap();
    assert!(!codes(&diags(&mut with_rows)).contains(&"BKS0115"));
}

#[test]
fn second_read_fails_before_reading_any_file() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    copy_tiny(dir.path());
    let mut ctx = ctx();
    run(
        &reg,
        "io.read_bookshelf",
        &mut ctx,
        read_params(dir.path(), "a.sclib"),
    )
    .unwrap();
    let mut p = read_params(dir.path(), "b.sclib");
    p["nodes"] = json!("/nonexistent/x.nodes");
    let e = run(&reg, "io.read_bookshelf", &mut ctx, p).unwrap_err();
    assert_eq!(e.code().as_str(), "BKS0106");
}

#[test]
fn unreadable_input_is_io0002() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    copy_tiny(dir.path());
    std::fs::remove_file(dir.path().join("tiny.pl")).unwrap();
    let mut ctx = ctx();
    let e = run(
        &reg,
        "io.read_bookshelf",
        &mut ctx,
        read_params(dir.path(), "b.sclib"),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "IO0002");
    assert!(ctx.db.snapshot().design.libs.is_none());
}

fn write_params(dir: &Path, aux_dir: &Path) -> Value {
    let f = |d: &Path, ext: &str| d.join(format!("tiny.{ext}")).display().to_string();
    json!({
        "aux": f(aux_dir, "aux"), "nodes": f(dir, "nodes"), "nets": f(dir, "nets"),
        "pl": f(dir, "pl"), "scl": f(dir, "scl"),
    })
}

#[test]
fn write_bookshelf_round_trip_tiny() {
    let reg = standard();
    let src = tempfile::tempdir().unwrap();
    copy_tiny(src.path());
    let mut first = ctx();
    let one = run(
        &reg,
        "io.read_bookshelf",
        &mut first,
        read_params(src.path(), "a.sclib"),
    )
    .unwrap();
    let out = tempfile::tempdir().unwrap();
    let wrote = run(
        &reg,
        "io.write_bookshelf",
        &mut first,
        write_params(out.path(), out.path()),
    )
    .unwrap();
    assert_eq!(
        wrote["aux"],
        out.path().join("tiny.aux").display().to_string()
    );
    for ext in ["aux", "nodes", "nets", "pl", "scl"] {
        assert!(out.path().join(format!("tiny.{ext}")).exists(), "{ext}");
    }
    let mut p = read_params(out.path(), "b.sclib");
    p.as_object_mut().unwrap().remove("wts");
    let mut second = ctx();
    let two = run(&reg, "io.read_bookshelf", &mut second, p).unwrap();
    // The library identity covers the input files, which differ in bytes.
    assert_ne!(one["library"], two["library"]);
    for k in ["top", "nodes", "terminals", "nets", "pins", "rows"] {
        assert_eq!(one[k], two[k], "{k}");
    }
    // A second round gives the same files, library and design.
    let again = tempfile::tempdir().unwrap();
    run(
        &reg,
        "io.write_bookshelf",
        &mut second,
        write_params(again.path(), again.path()),
    )
    .unwrap();
    for ext in ["aux", "nodes", "nets", "pl", "scl"] {
        let f = format!("tiny.{ext}");
        assert_eq!(
            std::fs::read(out.path().join(&f)).unwrap(),
            std::fs::read(again.path().join(&f)).unwrap(),
            "{ext}"
        );
    }
    let mut p = read_params(again.path(), "c.sclib");
    p.as_object_mut().unwrap().remove("wts");
    let mut third = ctx();
    let three = run(&reg, "io.read_bookshelf", &mut third, p).unwrap();
    assert_eq!(two["library"], three["library"]);
    assert!(
        second
            .db
            .snapshot()
            .design
            .content_eq(&third.db.snapshot().design)
    );
    // Nothing to note for a fully placed design.
    assert!(!codes(&diags(&mut first)).contains(&"BKS0206"));
}

#[test]
fn write_bookshelf_one_directory() {
    let reg = standard();
    let src = tempfile::tempdir().unwrap();
    copy_tiny(src.path());
    let mut ctx = ctx();
    run(
        &reg,
        "io.read_bookshelf",
        &mut ctx,
        read_params(src.path(), "a.sclib"),
    )
    .unwrap();
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let e = run(
        &reg,
        "io.write_bookshelf",
        &mut ctx,
        write_params(a.path(), b.path()),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "BKS0203");
    assert_eq!(std::fs::read_dir(a.path()).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(b.path()).unwrap().count(), 0);
    // The same directory spelled differently is the same directory.
    let dotted: PathBuf = a.path().join(".").join("tiny.nodes");
    let mut p = write_params(a.path(), a.path());
    p["nodes"] = json!(dotted.display().to_string());
    run(&reg, "io.write_bookshelf", &mut ctx, p).unwrap();
}

#[test]
fn write_bookshelf_notes_reach_the_step() {
    let reg = standard();
    let src = tempfile::tempdir().unwrap();
    copy_tiny(src.path());
    let mut ctx = ctx();
    run(
        &reg,
        "io.read_bookshelf",
        &mut ctx,
        read_params(src.path(), "a.sclib"),
    )
    .unwrap();
    let mut t = ctx.db.begin();
    t.place(
        craft_core::id::InstId::new(0),
        Point { x: 1, y: 2 },
        Orient::N,
        PlaceStatus::Unplaced,
    )
    .unwrap();
    let _ = t.commit("unplace");
    let _ = diags(&mut ctx);
    let out = tempfile::tempdir().unwrap();
    run(
        &reg,
        "io.write_bookshelf",
        &mut ctx,
        write_params(out.path(), out.path()),
    )
    .unwrap();
    let d = diags(&mut ctx);
    let note = d.iter().find(|d| d.code().as_str() == "BKS0206").unwrap();
    assert_eq!(note.severity(), Severity::Note);
}

#[test]
fn write_bookshelf_error_is_the_writer_diagnostic() {
    let reg = standard();
    let mut ctx = ctx();
    let out = tempfile::tempdir().unwrap();
    let e = run(
        &reg,
        "io.write_bookshelf",
        &mut ctx,
        write_params(out.path(), out.path()),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "BKS0208");
}

#[test]
fn checkpoint_of_a_read_resumes_and_detects_a_changed_library() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    copy_tiny(dir.path());
    let mut ctx = ctx();
    run(
        &reg,
        "io.read_bookshelf",
        &mut ctx,
        read_params(dir.path(), "b.sclib"),
    )
    .unwrap();
    let cp = craft_db::checkpoint::write(
        &ctx.db,
        CheckpointHash::root(b"t"),
        "t",
        FactSet::new(),
        &dir.path().join("a.sccp"),
    )
    .unwrap();
    let (db, _) =
        craft_db::checkpoint::read_owned(&cp.file, &sc_app::sections::section_registry()).unwrap();
    assert!(db.snapshot().design.content_eq(&ctx.db.snapshot().design));
    // The file under the recorded path changed: a named error, never a stale library.
    let mut other = self::ctx();
    other
        .env
        .knobs
        .insert("lib.synthetic.scale".to_owned(), KnobValue::Int(2));
    run(
        &reg,
        "io.read_bookshelf",
        &mut other,
        read_params(dir.path(), "c.sclib"),
    )
    .unwrap();
    std::fs::copy(dir.path().join("c.sclib"), dir.path().join("b.sclib")).unwrap();
    let e = craft_db::checkpoint::read_owned(&cp.file, &sc_app::sections::section_registry())
        .err()
        .unwrap();
    assert_eq!(Diagnostic::from(e).code().as_str(), "DB0107");
}
