//! `synth.lower` with `hier.mode = shared`: the merge of equal modules, the boundary set and
//! the facts that do not cross it (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValue, KnobValues};
use sc_app::{BuildId, Registry};
use sc_bit::{BIT, BitIr};
use sc_db::Db;
use sc_kernel::Ctx;
use sc_synth::shared::gates_of;
use sc_synth::{TOPS, Tops};
use sc_word::{Bits, OpKind, OpSpec, ValueId, WModuleId, WordIr};
use serde_json::{Value, json};

fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    ValueId::new(ir.op_results(op).start)
}

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Nary { kind, args }, None, None)
        .unwrap();
    ValueId::new(ir.op_results(op).start)
}

fn constant(ir: &mut WordIr, m: WModuleId, width: u32, v: u64) -> ValueId {
    let bits = Bits::from_u64(width, v).unwrap();
    let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
    ValueId::new(ir.op_results(op).start)
}

/// `y = flush ? 0 : a & b` on two bits, with the inputs `a`, `b` and `flush`.
fn leaf(ir: &mut WordIr, name: &str) -> WModuleId {
    let m = ir.add_module(name).unwrap();
    let a = input(ir, m, "a", 2);
    let b = input(ir, m, "b", 2);
    let flush = input(ir, m, "flush", 1);
    let and = nary(ir, m, OpKind::And, &[a, b]);
    let zero = constant(ir, m, 2, 0);
    let mx = ir
        .add_op(
            m,
            OpSpec::Mux {
                sel: flush,
                t: zero,
                f: and,
            },
            None,
            None,
        )
        .unwrap();
    let y = ValueId::new(ir.op_results(mx).start);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    m
}

/// `leaf` and `leaf__1` (equal content, two parameter sets of one definition); `top`
/// instantiates each once and ties `flush` to 0. Gives the IR and the ID of `top`.
fn design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let l0 = leaf(&mut ir, "leaf");
    let l1 = leaf(&mut ir, "leaf__1");
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    let zero = constant(&mut ir, top, 1, 0);
    for (k, callee) in [l0, l1].into_iter().enumerate() {
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee,
                    name: &name,
                    args: &[a, b, zero],
                },
                None,
                None,
            )
            .unwrap();
        let y = ValueId::new(ir.op_results(u).start);
        let out = format!("y{k}");
        ir.add_op(
            top,
            OpSpec::Output {
                name: &out,
                value: y,
            },
            None,
            None,
        )
        .unwrap();
    }
    (ir, top)
}

fn ctx(reg: &Registry, set: &[(&str, KnobValue)]) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    for (k, v) in set {
        knobs.insert((*k).to_owned(), v.clone());
    }
    c.env.knobs = knobs;
    let (word, top) = design();
    let mut t = c.db.begin();
    t.set_libs(crate::synth_lower::sky130().clone()).unwrap();
    t.set_extension(Arc::new(word.golden())).unwrap();
    t.set_extension(Arc::new(word)).unwrap();
    t.set_extension(Arc::new(Tops::new(&[top.raw()]))).unwrap();
    let _ = t.commit("setup");
    c
}

fn lower(reg: &Registry, c: &mut Ctx) -> Result<Value, Diagnostic> {
    reg.command("synth.lower").unwrap().run_json(c, json!({}))
}

fn notes(c: &mut Ctx, code: &str) -> Vec<String> {
    c.env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .filter(|d| d.code().as_str() == code)
        .map(|d| d.message)
        .collect()
}

fn bit(c: &Ctx) -> BitIr {
    c.db.snapshot().design.ext::<BitIr>(&BIT).unwrap().clone()
}

/// The gates of the live module called `name` that something reads: a constant that is part of
/// the module leaves the gates it decides in place, unread.
fn gates(ir: &BitIr, name: &str) -> u32 {
    let m = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == name)
        .unwrap();
    let unread = ir
        .unread_nodes()
        .unwrap()
        .into_iter()
        .filter(|&n| ir.node_module(n) == Some(m) && gates_of_kind(ir, n))
        .count();
    gates_of(ir, m) - u32::try_from(unread).unwrap()
}

fn gates_of_kind(ir: &BitIr, n: sc_bit::NodeId) -> bool {
    matches!(
        ir.node_kind(n),
        sc_bit::NodeKind::And | sc_bit::NodeKind::Xor
    )
}

fn shared(min: i64) -> [(&'static str, KnobValue); 2] {
    [
        ("hier.mode", KnobValue::Str("shared".into())),
        ("hier.share_min_gates", KnobValue::Int(min)),
    ]
}

#[test]
fn flat_mode_is_unchanged() {
    let reg = registry();
    let mut c = ctx(&reg, &[]);
    let out = lower(&reg, &mut c).unwrap();
    // No merge: three modules, no contents, no occurrences, no note of the shared mode.
    assert_eq!(out["modules"], 3, "{out}");
    assert!(out.get("contents").is_none() && out.get("occurrences").is_none());
    assert!(notes(&mut c, "SYN0134").is_empty());
    assert!(notes(&mut c, "SYN0135").is_empty());
    let snap = c.db.snapshot();
    assert!(snap.design.ext::<Tops>(&TOPS).unwrap().applied().is_empty());
    // The constant of the instances is part of the leaves, as before.
    let ir = bit(&c);
    assert_eq!(gates(&ir, "leaf"), 2);
    assert_eq!(gates(&ir, "leaf__1"), 2);
}

#[test]
fn shared_merges_and_reports_contents() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(0));
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["modules"], 2, "{out}");
    assert_eq!(out["contents"], 2);
    assert_eq!(out["occurrences"], 3);
    let ir = bit(&c);
    let names: Vec<&str> = ir
        .modules()
        .into_iter()
        .map(|m| ir.module_name(m))
        .collect();
    assert_eq!(names, ["leaf", "top"]);
    let note = notes(&mut c, "SYN0134");
    assert_eq!(note.len(), 1, "{note:?}");
    assert!(note[0].starts_with("1 modules merged: 2 distinct contents for 3 occurrences"));
    assert!(
        note[0].contains("leaf: 1 contents, 2 occurrences"),
        "{}",
        note[0]
    );
}

#[test]
fn no_constant_crosses_a_shared_port() {
    let reg = registry();
    // The leaf is a boundary: both instances tie `flush` to 0 and the leaf keeps its logic.
    let mut c = ctx(&reg, &shared(0));
    lower(&reg, &mut c).unwrap();
    assert_eq!(gates(&bit(&c), "leaf"), 4);
    let note = notes(&mut c, "SYN0135");
    assert_eq!(note.len(), 1, "{note:?}");
    assert!(
        note[0].starts_with("module leaf: 1 input bit is tied"),
        "{}",
        note[0]
    );
    assert!(note[0].ends_with("flush[0]"), "{}", note[0]);
    // Not a boundary (too small): the constant folds the leaf and no note is made.
    let mut c = ctx(&reg, &shared(1_000_000));
    lower(&reg, &mut c).unwrap();
    assert_eq!(gates(&bit(&c), "leaf"), 2);
    assert!(notes(&mut c, "SYN0135").is_empty());
}

#[test]
fn the_threshold_decides_what_stays_shared() {
    let reg = registry();
    let applied = |c: &Ctx| c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().applied();
    // The leaf has 4 gates before its constant is known: 0 and 4 keep it, 5 does not.
    for (min, kept) in [(0, true), (4, true), (5, false), (1_000_000, false)] {
        let mut c = ctx(&reg, &shared(min));
        lower(&reg, &mut c).unwrap();
        // `leaf` is the first Word IR module.
        assert_eq!(
            applied(&c),
            // Both parameter sets are applied: the golden side keeps `leaf` and `leaf__1`.
            if kept { vec![0, 1] } else { vec![] },
            "min {min}"
        );
    }
}

#[test]
fn a_block_stays_shared_whatever_the_threshold() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(1_000_000));
    reg.command("design.block")
        .unwrap()
        .run_json(&mut c, json!({"module": "leaf"}))
        .unwrap();
    lower(&reg, &mut c).unwrap();
    let ir = bit(&c);
    // The two parameter sets of the block definition merge, and the survivor is a boundary.
    assert_eq!(ir.modules().len(), 2);
    assert_eq!(gates(&ir, "leaf"), 4);
    let snap = c.db.snapshot();
    assert_eq!(snap.design.ext::<Tops>(&TOPS).unwrap().applied(), [0, 1]);
}

#[test]
fn keep_is_no_longer_a_value() {
    let reg = registry();
    let knob = reg.knob("hier.mode").unwrap();
    let e = knob.check(&KnobValue::Str("keep".into())).unwrap_err();
    assert!(
        e.message.contains("flat") && e.message.contains("shared"),
        "{}",
        e.message
    );
    assert!(knob.check(&KnobValue::Str("shared".into())).is_ok());
    assert_eq!(
        reg.knob("hier.share_min_gates").unwrap().default,
        KnobValue::Int(1000)
    );
}

/// A module below the threshold never merges: both parameter sets stay, and each folds the
/// constant of its own instance.
#[test]
fn modules_below_the_threshold_do_not_merge() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(5));
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["modules"], 3, "{out}");
    assert_eq!(out["contents"], 3);
    let ir = bit(&c);
    assert_eq!(gates(&ir, "leaf"), 2);
    assert_eq!(gates(&ir, "leaf__1"), 2);
    let note = notes(&mut c, "SYN0134");
    assert!(note[0].starts_with("0 modules merged"), "{note:?}");
}

/// `synth.remove_unread` after a shared lowering keeps the logic of the boundary: the constant
/// of the instances is not used in the leaf, and the sweep with the golden side runs.
#[test]
fn remove_unread_keeps_the_logic_of_a_shared_leaf() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(0));
    lower(&reg, &mut c).unwrap();
    let run = |c: &mut Ctx, p: Value| {
        reg.command("synth.remove_unread")
            .unwrap()
            .run_json(c, p)
            .unwrap()
    };
    let out = run(&mut c, json!({}));
    assert_eq!(out["registers_removed"], 0, "{out}");
    assert_eq!(gates(&bit(&c), "leaf"), 4);
    run(&mut c, json!({"flat_only": true}));
    assert_eq!(gates(&bit(&c), "leaf"), 4);
}
