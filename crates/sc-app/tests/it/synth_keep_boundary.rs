//! `synth.keep_boundary`: the marker, `db = false`, the errors and what the passes then read.
#![allow(clippy::unwrap_used, clippy::assert_is_empty, reason = "test code")]

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::fact::{Fact, SYNTH_CONTRACTS};
use sc_api::knob::KnobValues;
use sc_app::{BuildId, Registry};
use sc_db::{Db, HIER, HierRecord, Keep};
use sc_kernel::Ctx;
use sc_synth::{TOPS, Tops, kept_in};
use sc_word::WordIr;
use serde_json::{Value, json};

fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

/// A design with the modules `leaf` and `top` in the database and, with `word`, in the Word IR.
fn ctx(reg: &Registry, word: bool) -> Ctx {
    ctx_with(reg, word, true)
}

fn ctx_with(reg: &Registry, word: bool, db_modules: bool) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    c.env.knobs = knobs;
    let mut t = c.db.begin();
    if db_modules {
        t.add_module("leaf");
        t.add_module("top");
    }
    if word {
        let mut w = WordIr::new();
        w.add_module("leaf").unwrap();
        w.add_module("top").unwrap();
        t.set_extension(Arc::new(w)).unwrap();
    }
    let _ = t.commit("setup");
    c
}

fn marker(c: &Ctx, module: &str) -> Option<Keep> {
    c.db.snapshot()
        .design
        .ext::<HierRecord>(&HIER)
        .and_then(|h| h.keep_of(module))
}

/// The modules of a Bit IR with the names `leaf` and `top` that the design keeps.
fn kept_names(c: &Ctx) -> Vec<String> {
    let snap = c.db.snapshot();
    let mut ir = sc_bit::BitIr::new();
    ir.add_module("leaf");
    ir.add_module("top");
    kept_in(&ir, &snap.design)
        .into_iter()
        .map(|m| ir.module_name(m).to_owned())
        .collect()
}

fn keep(reg: &Registry, c: &mut Ctx, params: Value) -> Result<Value, Diagnostic> {
    reg.command("synth.keep_boundary")
        .unwrap()
        .run_json(c, params)
}

#[test]
fn contract() {
    let row = SYNTH_CONTRACTS
        .iter()
        .find(|r| r.command == "synth.keep_boundary")
        .unwrap();
    assert_eq!(row.requires, [Fact::Word]);
    assert_eq!(row.invalidates, [Fact::Bit, Fact::Netlist]);
}

#[test]
fn nothing_is_kept_unless_asked() {
    let reg = registry();
    let c = ctx(&reg, true);
    assert_eq!(marker(&c, "leaf"), None);
    assert!(kept_names(&c).is_empty());
}

#[test]
fn the_default_sets_the_database_marker() {
    let reg = registry();
    let mut c = ctx(&reg, true);
    keep(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    assert_eq!(marker(&c, "leaf"), Some(Keep::Block));
    assert_eq!(marker(&c, "top"), None);
    assert_eq!(kept_names(&c), ["leaf"]);
}

#[test]
fn db_false_leaves_the_database_marker_unset() {
    let reg = registry();
    let mut c = ctx(&reg, true);
    let out = keep(&reg, &mut c, json!({ "module": "leaf", "db": false })).unwrap();
    assert_eq!(out["db"], false);
    assert_eq!(marker(&c, "leaf"), None);
    {
        let snap = c.db.snapshot();
        assert!(snap.design.ext::<HierRecord>(&HIER).is_none());
        assert_eq!(snap.design.ext::<Tops>(&TOPS).unwrap().kept().len(), 1);
    }
    assert_eq!(kept_names(&c), ["leaf"]);
}

#[test]
fn errors_leave_the_design_as_it_was() {
    let reg = registry();
    let mut c = ctx(&reg, false);
    let e = keep(&reg, &mut c, json!({ "module": "leaf" })).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0801");
    assert_eq!(marker(&c, "leaf"), None);
    let mut c = ctx(&reg, true);
    let e = keep(&reg, &mut c, json!({ "module": "nope", "db": false })).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0802");
    assert!(kept_names(&c).is_empty());
}

#[test]
fn the_default_works_before_the_database_has_modules() {
    // The RTL flow: a Word IR and no database module.
    let reg = registry();
    let mut c = ctx_with(&reg, true, false);
    keep(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    assert_eq!(kept_names(&c), ["leaf"]);
}

#[test]
fn an_existing_mib_marker_is_not_replaced() {
    let reg = registry();
    let mut c = ctx(&reg, true);
    let mut t = c.db.begin();
    sc_db::set_keep(&mut t, "leaf", Some(Keep::Mib)).unwrap();
    let _ = t.commit("mib");
    keep(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    assert_eq!(marker(&c, "leaf"), Some(Keep::Mib));
}
