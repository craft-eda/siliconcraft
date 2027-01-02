//! `design.block`: the marker, the name check, the guard of a block with several occurrences
//! and what the passes then read.
#![allow(clippy::unwrap_used, clippy::assert_is_empty, reason = "test code")]

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::fact::{Fact, SYNTH_CONTRACTS};
use craft_api::knob::KnobValues;
use craft_cmd_base::BuildId;
use craft_core::id::ModuleId;
use craft_core::names::NameLookup;
use craft_db::{Db, HIER, HierRecord, MasterRef, blocks};
use craft_kernel::Ctx;
use craft_word::WordIr;
use sc_app::Registry;
use sc_synth::{Tops, applied_in, blocks_in, propagate_port_constants, word_ids_of};
use serde_json::{Value, json};

fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

/// The Word IR modules of a design: `leaf`, `top`.
fn word_ir() -> WordIr {
    let mut w = WordIr::new();
    w.add_module("leaf").unwrap();
    w.add_module("leaf_1").unwrap();
    w.add_module("top").unwrap();
    w
}

fn knobs(reg: &Registry) -> KnobValues {
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // The tests run the self-checks (`run.self_check` is off by default).
    knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(true),
    );
    knobs
}

/// A design with the modules `leaf` and `top` in the database (`top` has `uses` instances of
/// `leaf`) and, with `word`, in the Word IR.
fn ctx_with(reg: &Registry, word: bool, db_modules: bool, uses: usize) -> Ctx {
    let mut c = Ctx::new(Db::new());
    c.env.knobs = knobs(reg);
    let mut t = c.db.begin();
    if db_modules {
        let leaf = t.add_module("leaf");
        let top = t.add_module("top");
        for k in 0..uses {
            t.add_inst(
                craft_db::ROOT_SCOPE,
                &format!("u{k}"),
                top,
                MasterRef::Module(leaf),
            )
            .unwrap();
        }
        t.set_top(Some(top)).unwrap();
    }
    if word {
        let w = word_ir();
        crate::synth_lower::link_sets(&mut t, &w, crate::synth_lower::SETS);
        t.set_extension(Arc::new(w)).unwrap();
    }
    let _ = t.commit("setup");
    c
}

fn ctx(reg: &Registry, word: bool) -> Ctx {
    ctx_with(reg, word, true, 1)
}

fn names(c: &Ctx) -> Vec<String> {
    let snap = c.db.snapshot();
    snap.design
        .ext::<HierRecord>(&HIER)
        .map(|h| blocks(h).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// The modules of a Bit IR with the names `leaf`, `leaf_1` (another parameter set of `leaf`),
/// `leaf_x`, `leafy` (other definitions) and `top` that the design has as blocks.
fn block_modules(c: &Ctx) -> Vec<String> {
    let snap = c.db.snapshot();
    let mut ir = craft_bit::BitIr::new();
    ir.add_module("leaf");
    ir.add_module("leaf_1");
    ir.add_module("leaf_x");
    ir.add_module("leafy");
    ir.add_module("top");
    blocks_in(&ir, &snap.design)
        .into_iter()
        .map(|m| ir.module_name(m).to_owned())
        .collect()
}

fn block(reg: &Registry, c: &mut Ctx, params: Value) -> Result<Value, Diagnostic> {
    reg.command("design.block").unwrap().run_json(c, params)
}

fn leaf_id(c: &Ctx) -> ModuleId {
    let d = c.db.snapshot().design;
    (0..d.modules.len())
        .find(|&m| d.name(*d.modules.name.get(m)) == "leaf")
        .map(ModuleId::new)
        .unwrap()
}

/// An edit inside `leaf`, which a guard refuses with `DB0021`.
fn edit_leaf(c: &mut Ctx) -> Result<(), craft_db::DbError> {
    let leaf = leaf_id(c);
    let mut t = c.db.begin();
    t.add_net(craft_db::ROOT_SCOPE, "w", leaf)?;
    let _ = t.commit("edit");
    Ok(())
}

#[test]
fn contract() {
    let row = SYNTH_CONTRACTS
        .iter()
        .find(|r| r.command == "design.block")
        .unwrap();
    assert_eq!(row.requires, <[Fact; 0]>::default());
    assert_eq!(row.invalidates, [Fact::Bit]);
    let reg = registry();
    let m = reg.command("design.block").unwrap().meta();
    assert_eq!(m.invalidates, row.invalidates);
    assert!(m.undoable);
}

#[test]
fn nothing_is_a_block_unless_asked() {
    let reg = registry();
    let c = ctx(&reg, true);
    assert!(names(&c).is_empty());
    assert!(block_modules(&c).is_empty());
}

#[test]
fn the_command_marks_the_definition() {
    let reg = registry();
    let mut c = ctx(&reg, true);
    let out = block(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    assert_eq!(out["definition"], "leaf");
    assert_eq!(names(&c), ["leaf"]);
    assert_eq!(block_modules(&c), ["leaf", "leaf_1"]);
}

#[test]
fn block_marks_every_parameter_set() {
    // `leaf` elaborated with two parameter sets: `leaf` and `leaf_1`. Both are boundaries in
    // what the stage `lower` applies, and `leafy` and `leaf_x` are other definitions.
    let reg = registry();
    let mut c = ctx(&reg, false);
    let mut w = WordIr::new();
    let leaf = w.add_module("leaf").unwrap();
    let leaf1 = w.add_module("leaf_1").unwrap();
    w.add_module("top").unwrap();
    let mut t = c.db.begin();
    crate::synth_lower::link_sets(&mut t, &w, crate::synth_lower::SETS);
    t.set_extension(Arc::new(w.clone())).unwrap();
    let _ = t.commit("word");
    block(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    assert_eq!(block_modules(&c), ["leaf", "leaf_1"]);
    let snap = c.db.snapshot();
    let mut ir = craft_bit::BitIr::new();
    ir.add_module("leaf");
    ir.add_module("leaf_1");
    ir.add_module("top");
    let kept = blocks_in(&ir, &snap.design);
    let tops = Tops::new(&[]).with_applied(&word_ids_of(&ir, &w, &kept));
    let applied: Vec<&str> = applied_in(&ir, &w, Some(&tops))
        .into_iter()
        .map(|m| ir.module_name(m))
        .collect();
    assert_eq!(applied, ["leaf", "leaf_1"]);
    assert_eq!(tops.applied(), [leaf.raw(), leaf1.raw()]);
}

#[test]
fn a_copy_of_a_block_is_a_block() {
    let reg = registry();
    let mut c = ctx_with(&reg, false, true, 2);
    let mut t = c.db.begin();
    craft_db::uniquify(&mut t).unwrap();
    let _ = t.commit("uniquify");
    block(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    let snap = c.db.snapshot();
    let h = snap.design.ext::<HierRecord>(&HIER).unwrap();
    assert!(
        h.is_block("leaf") && h.is_block("leaf_1"),
        "{:?}",
        h.origins()
    );
    assert!(!h.is_block("top"));
}

#[test]
fn an_unknown_definition_is_its_new_code() {
    let reg = registry();
    let mut c = ctx(&reg, true);
    let epoch = c.db.snapshot().epoch;
    let e = block(&reg, &mut c, json!({ "module": "nope" })).unwrap_err();
    assert_eq!(e.code().as_str(), "APP1446");
    assert_eq!(
        e.message,
        "no module of the Word IR or of the design comes from the definition nope"
    );
    assert_eq!(c.db.snapshot().epoch, epoch);
    assert!(names(&c).is_empty());
    // A design with no Word IR and no module names none either.
    let mut c = ctx_with(&reg, false, false, 0);
    let e = block(&reg, &mut c, json!({ "module": "leaf" })).unwrap_err();
    assert_eq!(e.code().as_str(), "APP1446");
    // `leafy` is no parameter set of `leaf`.
    let mut c = ctx_with(&reg, false, false, 0);
    let mut w = WordIr::new();
    w.add_module("leafy").unwrap();
    let mut t = c.db.begin();
    t.set_extension(Arc::new(w)).unwrap();
    let _ = t.commit("word");
    let e = block(&reg, &mut c, json!({ "module": "leaf" })).unwrap_err();
    assert_eq!(e.code().as_str(), "APP1446");
}

#[test]
fn block_works_before_the_design_has_modules() {
    // The RTL flow: a Word IR and no database module.
    let reg = registry();
    let mut c = ctx_with(&reg, true, false, 0);
    block(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    assert_eq!(names(&c), ["leaf"]);
    assert_eq!(block_modules(&c), ["leaf", "leaf_1"]);
}

#[test]
fn a_block_with_two_occurrences_guards_edits() {
    let reg = registry();
    let mut c = ctx_with(&reg, true, true, 2);
    edit_leaf(&mut c).unwrap();
    block(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    let e = edit_leaf(&mut c).unwrap_err();
    assert_eq!(Diagnostic::from(e).code().as_str(), "DB0021");
    // The module above is not reached.
    let top = c.db.snapshot().design.top.unwrap();
    let mut t = c.db.begin();
    t.add_net(craft_db::ROOT_SCOPE, "free", top).unwrap();
}

/// After `uniquify` each copy of a block is a module with one occurrence: it is no longer
/// guarded and an edit inside it succeeds. Before it, the block with two instances is guarded.
#[test]
fn an_edit_inside_a_copy_after_uniquify_succeeds() {
    let reg = registry();
    let mut c = ctx_with(&reg, true, true, 2);
    block(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    let e = edit_named(&mut c, "leaf").unwrap_err();
    assert_eq!(Diagnostic::from(e).code().as_str(), "DB0021");
    let mut t = c.db.begin();
    assert_eq!(craft_db::uniquify(&mut t).unwrap(), 1);
    let _ = t.commit("uniquify");
    let snap = c.db.snapshot();
    let h = snap.design.ext::<HierRecord>(&HIER).unwrap();
    let copy = h
        .origins()
        .into_iter()
        .find(|(_, o)| *o == "leaf")
        .map(|(c, _)| c.to_owned())
        .unwrap();
    // Each module has one occurrence now: the original and its copy can be edited.
    edit_named(&mut c, "leaf").unwrap();
    edit_named(&mut c, &copy).unwrap();
    // The copy is still a block: a fixed boundary.
    assert!(h.is_block(&copy));
}

#[test]
fn a_block_with_one_occurrence_can_be_edited() {
    let reg = registry();
    let mut c = ctx_with(&reg, true, true, 1);
    block(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    edit_leaf(&mut c).unwrap();
}

/// An edit of the module `name`: `DB0021` when a block with more than one occurrence guards it.
fn edit_named(c: &mut Ctx, name: &str) -> Result<(), craft_db::DbError> {
    let d = c.db.snapshot().design;
    let m = (0..d.modules.len())
        .find(|&m| d.name(*d.modules.name.get(m)) == name)
        .map(ModuleId::new)
        .unwrap();
    let mut t = c.db.begin();
    t.add_net(craft_db::ROOT_SCOPE, "w", m)?;
    let _ = t.commit("edit");
    Ok(())
}

/// Two parameter sets of a block used once each are two contents, not a block used twice: the
/// guard counts the occurrences of one content (a module and its content copies). A set that two
/// instances use is guarded.
#[test]
fn two_parameter_sets_used_once_each_are_no_block_used_twice() {
    let reg = registry();
    let mut c = ctx_with(&reg, true, true, 1);
    let top = c.db.snapshot().design.top.unwrap();
    let mut t = c.db.begin();
    let set = t.add_module("leaf_1");
    t.add_inst(craft_db::ROOT_SCOPE, "v0", top, MasterRef::Module(set))
        .unwrap();
    let rec = t
        .design()
        .ext::<HierRecord>(&HIER)
        .cloned()
        .unwrap_or_default()
        .with_parameter_sets(&[("leaf_1".to_owned(), "leaf".to_owned())]);
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("a second parameter set");
    block(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    edit_named(&mut c, "leaf").unwrap();
    edit_named(&mut c, "leaf_1").unwrap();
    // The set used twice is a block used twice: its module is guarded, the other is not.
    let mut t = c.db.begin();
    t.add_inst(craft_db::ROOT_SCOPE, "v1", top, MasterRef::Module(set))
        .unwrap();
    let _ = t.commit("a second instance of the set");
    let e = edit_named(&mut c, "leaf_1").unwrap_err();
    assert_eq!(Diagnostic::from(e).code().as_str(), "DB0021");
    edit_named(&mut c, "leaf").unwrap();
}

#[test]
fn adding_a_second_instance_guards_the_block() {
    let reg = registry();
    let mut c = ctx_with(&reg, true, true, 1);
    block(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    edit_leaf(&mut c).unwrap();
    let top = c.db.snapshot().design.top.unwrap();
    let leaf = leaf_id(&c);
    let mut t = c.db.begin();
    let second = t
        .add_inst(craft_db::ROOT_SCOPE, "u1", top, MasterRef::Module(leaf))
        .unwrap();
    let _ = t.commit("second");
    let e = edit_leaf(&mut c).unwrap_err();
    assert_eq!(Diagnostic::from(e).code().as_str(), "DB0021");
    // Deleting it lifts the guard again.
    let mut t = c.db.begin();
    t.delete_inst(second).unwrap();
    let _ = t.commit("delete");
    edit_leaf(&mut c).unwrap();
}

#[test]
fn undo_removes_the_block() {
    let reg = registry();
    let mut c = ctx_with(&reg, true, true, 2);
    block(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    assert_eq!(names(&c), ["leaf"]);
    assert!(edit_leaf(&mut c).is_err());
    c.db.undo().unwrap();
    assert!(names(&c).is_empty());
    edit_leaf(&mut c).unwrap();
}

#[test]
fn a_constant_on_a_block_input_stays_outside_the_block() {
    // `child(a, de)`: `o1 = a & de`; `top` ties both inputs of two instances to 0. An unmarked
    // module takes the facts, a block is a fixed boundary and takes none.
    let reg = registry();
    for marked in [false, true] {
        let mut c = ctx_with(&reg, false, false, 0);
        let mut w = WordIr::new();
        w.add_module("child").unwrap();
        w.add_module("top").unwrap();
        let mut t = c.db.begin();
        t.set_extension(Arc::new(w)).unwrap();
        let _ = t.commit("word");
        if marked {
            block(&reg, &mut c, json!({ "module": "child" })).unwrap();
        }
        let mut ir = craft_bit::BitIr::new();
        let child = ir.add_module("child");
        let a = ir.add_input(child, "a", 0).unwrap();
        let de = ir.add_input(child, "de", 0).unwrap();
        let o1 = ir.and(child, a, de, None).unwrap();
        ir.add_output(child, "o1", 0, o1).unwrap();
        let top = ir.add_module("top");
        for k in 0..2 {
            let (_, outs) = ir
                .inst(
                    top,
                    child,
                    &format!("u{k}"),
                    &[craft_bit::Lit::FALSE, craft_bit::Lit::FALSE],
                )
                .unwrap();
            ir.add_output(top, &format!("r{k}"), 0, outs[0]).unwrap();
        }
        let kept = blocks_in(&ir, &c.db.snapshot().design);
        assert_eq!(kept.len(), usize::from(marked));
        let got = propagate_port_constants(&mut ir, sc_synth::Fixed::new(&[], &kept)).unwrap();
        assert_eq!(got.ports(), if marked { 0 } else { 2 }, "marked {marked}");
        let folded = driver(&ir, child, "o1") == craft_bit::Lit::FALSE;
        assert_eq!(folded, !marked, "marked {marked}");
        assert_eq!(
            ir.ports_of(child)
                .into_iter()
                .filter(|&p| ir.port_info(p).dir == craft_bit::BitPortDir::In)
                .count(),
            2,
            "marked {marked}"
        );
    }
}

fn driver(ir: &craft_bit::BitIr, m: craft_bit::BModuleId, name: &str) -> craft_bit::Lit {
    ir.ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .find(|p| p.dir == craft_bit::BitPortDir::Out && ir.str(p.name) == name)
        .map(|p| craft_bit::Lit::from_raw(p.driver))
        .unwrap()
}

#[test]
fn a_block_declared_before_a_netlist_read_guards_it() {
    // The RTL flow declares the block, then a netlist with two instances of it is read (a bulk
    // commit): the guard is computed when the netlist is in.
    let reg = registry();
    let mut c = ctx_with(&reg, true, false, 0);
    let mut t = c.db.begin();
    t.set_libs(crate::synth_lower::sky130().clone()).unwrap();
    let _ = t.commit("libs");
    block(&reg, &mut c, json!({ "module": "leaf" })).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path().join("n.v");
    std::fs::write(
        &v,
        "module leaf(input a, output y); wire t; endmodule\n\
         module top(input a, output y1, output y2);\n\
         leaf u0(.a(a), .y(y1));\n\
         leaf u1(.a(a), .y(y2));\n\
         endmodule\n",
    )
    .unwrap();
    reg.command("io.read_verilog")
        .unwrap()
        .run_json(&mut c, json!({ "files": [v] }))
        .unwrap();
    let e = edit_leaf(&mut c).unwrap_err();
    assert_eq!(Diagnostic::from(e).code().as_str(), "DB0021");
}
