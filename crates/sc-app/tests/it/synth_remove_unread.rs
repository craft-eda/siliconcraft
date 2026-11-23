//! `synth.remove_unread`: the contract, what the command commits, the note and how it fails.
#![allow(clippy::unwrap_used, clippy::assert_is_empty, reason = "test code")]

use std::sync::Arc;

use sc_api::command::CommandKind;
use sc_api::diag::Diagnostic;
use sc_api::fact::{Fact, SYNTH_CONTRACTS};
use sc_api::knob::{KnobValue, KnobValues};
use sc_app::{BuildId, Registry};
use sc_bit::{BIT, BitIr, DffSpec, Lit};
use sc_db::Db;
use sc_kernel::Ctx;
use serde_json::{Value, json};

fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

/// `top`: `live` drives the output `o`; `tail` feeds `head`, which nothing reads. `sub`: one
/// register that nothing reads.
fn design() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let spec = |d: Lit| DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, live) = ir.dff(m, spec(a), "live[0]", None).unwrap();
    let (_, tail) = ir.dff(m, spec(a), "tail[0]", None).unwrap();
    ir.dff(m, spec(tail), "head[0]", None).unwrap();
    ir.add_output(m, "o", 0, live).unwrap();
    let sub = ir.add_module("sub");
    let sc = ir.add_input(sub, "clk", 0).unwrap();
    let sa = ir.add_input(sub, "a", 0).unwrap();
    let leaf_dff = DffSpec {
        clk: sc,
        d: sa,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    ir.dff(sub, leaf_dff, "unused", None).unwrap();
    ir
}

fn ctx(reg: &Registry, bit: Option<BitIr>) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // These tests build the Bit IR by hand: the register correspondence needs the frozen Word IR
    // that `synth.elaborate` makes (`SYN1116`), and has its own tests.
    knobs.insert("synth.seq_sweep".into(), KnobValue::Bool(false));
    c.env.knobs = knobs;
    if let Some(b) = bit {
        let mut t = c.db.begin();
        t.set_extension(Arc::new(b)).unwrap();
        let _ = t.commit("setup");
    }
    c
}

fn call(reg: &Registry, c: &mut Ctx) -> Result<Value, Diagnostic> {
    reg.command("synth.remove_unread")
        .unwrap()
        .run_json(c, json!({}))
}

fn emitted(c: &mut Ctx) -> Vec<Diagnostic> {
    c.env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .collect()
}

#[test]
fn contract_and_knobs() {
    let reg = registry();
    let m = reg.command("synth.remove_unread").unwrap().meta();
    let row = SYNTH_CONTRACTS
        .iter()
        .find(|r| r.command == "synth.remove_unread")
        .unwrap();
    assert_eq!(m.requires, row.requires);
    assert_eq!(m.requires, [Fact::Bit]);
    assert_eq!(m.invalidates, [Fact::Netlist]);
    assert_eq!(
        m.knobs,
        [
            "synth",
            "hier",
            "equiv.resets",
            "equiv.clock",
            "equiv.reset_steps",
            "check",
            "sat",
            "datapath"
        ]
    );
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable && m.cancellable);
}

#[test]
fn removes_and_reports_one_note_for_each_module() {
    let reg = registry();
    let mut c = ctx(&reg, Some(design()));
    let before = c.db.snapshot().epoch;
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["modules"], 2, "{out}");
    assert_eq!(out["registers_removed"], 3);
    assert_eq!(out["gates_removed"], 0);
    assert_eq!(out["registers_before"], 4);
    assert_eq!(out["registers_after"], 1);
    assert_ne!(c.db.snapshot().epoch, before);
    let notes: Vec<_> = emitted(&mut c)
        .into_iter()
        .filter(|d| d.code().as_str() == "SYN0601")
        .map(|d| d.message)
        .collect();
    assert_eq!(
        notes,
        [
            "module top: removed 2 register bits that nothing reads, and 0 gates that fed only unread nodes",
            "module sub: removed 1 register bits that nothing reads, and 0 gates that fed only unread nodes",
        ]
    );
    let bit = c.db.snapshot().design.ext::<BitIr>(&BIT).cloned().unwrap();
    assert!(
        sc_bit::verify(&bit, &c.db.snapshot().design.dp_regions)
            .diags
            .is_empty()
    );
    // One undo brings the first Bit IR back.
    c.db.undo().unwrap();
    let back = c.db.snapshot().design.ext::<BitIr>(&BIT).cloned().unwrap();
    assert!(back.content_eq(&design()));
}

#[test]
fn a_second_run_changes_nothing() {
    let reg = registry();
    let mut c = ctx(&reg, Some(design()));
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    let epoch = c.db.snapshot().epoch;
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["registers_removed"], 0);
    assert_eq!(out["modules"], 0);
    assert_eq!(c.db.snapshot().epoch, epoch);
    // The only thing it says is that no reset is listed.
    let codes: Vec<_> = emitted(&mut c)
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    assert_eq!(codes, ["SYN0903"]);
}

#[test]
fn gates_alone_are_removed_without_a_note_and_are_not_a_module_that_lost_a_register() {
    let reg = registry();
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, a).unwrap();
    let mut c = ctx(&reg, Some(ir));
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["modules"], 0, "{out}");
    assert_eq!(out["registers_removed"], 0);
    assert_eq!(out["gates_removed"], 1);
    assert!(
        emitted(&mut c)
            .iter()
            .all(|d| d.code().as_str() != "SYN0601")
    );
}

#[test]
fn a_design_without_a_bit_ir_is_syn0602() {
    let reg = registry();
    let mut c = ctx(&reg, None);
    let before = c.db.snapshot().epoch;
    let e = call(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0602");
    assert!(e.message.contains("synth.lower"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn hold_constants_off_raises_no_hold_note_and_on_raises_the_notes() {
    let reg = registry();
    let mut c = ctx(&reg, Some(design()));
    c.env
        .knobs
        .insert("synth.hold_constants".into(), KnobValue::Bool(false));
    call(&reg, &mut c).unwrap();
    assert!(
        emitted(&mut c)
            .iter()
            .all(|d| !d.code().as_str().starts_with("SYN09"))
    );
    // On, with no reset listed: SYN0903, and the removal is the same.
    let mut c = ctx(&reg, Some(design()));
    c.env
        .knobs
        .insert("synth.hold_constants".into(), KnobValue::Bool(true));
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["registers_removed"], 3);
    let codes: Vec<_> = emitted(&mut c)
        .into_iter()
        .map(|d| d.code().as_str().to_owned())
        .filter(|c| c.starts_with("SYN09"))
        .collect();
    assert_eq!(codes, ["SYN0903"]);
    // On, naming a port the top lacks and a bad clock shape.
    let mut c = ctx(&reg, Some(design()));
    c.env
        .knobs
        .insert("synth.hold_constants".into(), KnobValue::Bool(true));
    c.env.knobs.insert(
        "equiv.resets".into(),
        KnobValue::Map([("rst_n".to_owned(), "low".to_owned())].into()),
    );
    c.env.knobs.insert(
        "equiv.clock".into(),
        KnobValue::List(vec!["clk".into(), "posedge".into()]),
    );
    call(&reg, &mut c).unwrap();
    let notes: Vec<_> = emitted(&mut c)
        .into_iter()
        .filter(|d| d.code().as_str().starts_with("SYN09"))
        .map(|d| (d.code().as_str().to_owned(), d.message))
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, "SYN0911");
    assert!(notes[0].1.contains("`rst_n`") && notes[0].1.contains("top, sub"));
    c.env.knobs.insert(
        "equiv.clock".into(),
        KnobValue::List(vec!["clk".into(), "up".into()]),
    );
    assert_eq!(call(&reg, &mut c).unwrap_err().code().as_str(), "APP1002");
}

fn call_flat_only(reg: &Registry, c: &mut Ctx) -> Result<Value, Diagnostic> {
    reg.command("synth.remove_unread")
        .unwrap()
        .run_json(c, json!({"flat_only": true}))
}

/// With `hier.mode = shared` the step after the inline runs on the shared modules; the
/// removal is the one of the plain step, and with `flat` it still runs on the body.
#[test]
fn flat_only_runs_under_shared_and_removes_what_nothing_reads() {
    let reg = registry();
    let mut c = ctx(&reg, Some(design()));
    c.env
        .knobs
        .insert("hier.mode".into(), KnobValue::Str("shared".into()));
    let before = c.db.snapshot().epoch;
    let out = call_flat_only(&reg, &mut c).unwrap();
    assert_eq!(out["registers_removed"], 3, "{out}");
    assert_eq!(out["registers_before"], 4);
    assert_eq!(out["registers_after"], 1);
    assert_ne!(c.db.snapshot().epoch, before);
}
