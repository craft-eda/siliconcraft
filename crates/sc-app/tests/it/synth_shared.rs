//! The stage `lower` with `hier.mode = shared`: the merge of equal modules, the boundary set and
//! the facts that do not cross it (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: the fixtures name their values by one letter"
)]

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValue, KnobValues};
use sc_app::Registry;
use sc_bit::{BIT, BitIr};
use sc_cmd_base::BuildId;
use sc_db::Db;
use sc_kernel::Ctx;
use sc_synth::shared::gates_of;
use sc_synth::{TOPS, Tops};
use sc_word::{Bits, OpKind, OpSpec, Reset, ResetKind, ValueId, WModuleId, WordIr};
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

/// `leaf` and `leaf_1` (equal content, two parameter sets of one definition); `top`
/// instantiates each once and ties `flush` to 0. Gives the IR and the ID of `top`.
fn design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let l0 = leaf(&mut ir, "leaf");
    let l1 = leaf(&mut ir, "leaf_1");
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
    ctx_of(reg, set, design())
}

fn ctx_of(reg: &Registry, set: &[(&str, KnobValue)], design: (WordIr, WModuleId)) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // The tests run the self-checks (`run.self_check` is off by default).
    knobs.insert("run.self_check".into(), sc_api::knob::KnobValue::Bool(true));
    for (k, v) in set {
        knobs.insert((*k).to_owned(), v.clone());
    }
    c.env.knobs = knobs;
    let (word, top) = design;
    let mut t = c.db.begin();
    t.set_libs(crate::synth_lower::sky130().clone()).unwrap();
    crate::synth_lower::link_sets(&mut t, &word, crate::synth_lower::SETS);
    t.set_extension(Arc::new(word.golden())).unwrap();
    t.set_extension(Arc::new(word)).unwrap();
    t.set_extension(Arc::new(Tops::new(&[top.raw()]))).unwrap();
    let _ = t.commit("setup");
    c
}

fn lower(reg: &Registry, c: &mut Ctx) -> Result<Value, Diagnostic> {
    crate::synth_check::stage(reg, c, "lower", json!({}))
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
    assert_eq!(notes(&mut c, "SYN0134"), Vec::<String>::new());
    assert_eq!(notes(&mut c, "SYN0140"), Vec::<String>::new());
    let snap = c.db.snapshot();
    assert_eq!(
        snap.design.ext::<Tops>(&TOPS).unwrap().applied(),
        Vec::<u32>::new()
    );
    // The constant of the instances is part of the leaves, and the copy puts both into the top.
    assert_eq!(out["inline"]["inlined"], true, "{out}");
    assert_eq!(out["inline"]["modules_before"], 3, "{out}");
    assert_eq!(out["inline"]["modules_after"], 1, "{out}");
    assert_eq!(live_names(&bit(&c)), ["top"]);
    assert_eq!(gates(&bit(&c), "top"), 4);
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
fn a_constant_that_every_instance_ties_is_applied_inside_a_shared_module() {
    let reg = registry();
    // The leaf is a boundary: both instances tie `flush` to 0, so the constant folds the mux
    // inside the module that stays shared, and no note says that a fact was given up.
    let mut c = ctx(&reg, &shared(0));
    lower(&reg, &mut c).unwrap();
    let folded = gates(&bit(&c), "leaf");
    assert!(folded < 4, "the leaf keeps {folded} gates");
    assert_eq!(notes(&mut c, "SYN0140"), Vec::<String>::new());
    // Not a boundary (too small): the constant folds the leaf, the copy puts the two folded
    // leaves into the top.
    let mut c = ctx(&reg, &shared(1_000_000));
    lower(&reg, &mut c).unwrap();
    assert_eq!(gates(&bit(&c), "top"), 2 * folded);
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
            // Both parameter sets are applied: the golden side keeps `leaf` and `leaf_1`.
            if kept { vec![0, 1] } else { vec![] },
            "min {min}"
        );
    }
}

#[test]
fn a_block_stays_shared_whatever_the_threshold() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(1_000_000));
    crate::synth_check::call(&reg, &mut c, "design.block", json!({"module": "leaf"})).unwrap();
    lower(&reg, &mut c).unwrap();
    let ir = bit(&c);
    // The two parameter sets of the block definition merge, and the survivor is a boundary.
    assert_eq!(ir.modules().len(), 2);
    // A block keeps its scope, not unoptimised content: the constant that both instances tie
    // folds the gates inside it.
    assert!(gates(&ir, "leaf") < 4, "{}", gates(&ir, "leaf"));
    let snap = c.db.snapshot();
    assert_eq!(snap.design.ext::<Tops>(&TOPS).unwrap().applied(), [0, 1]);
}

/// A block under `hier.mode = flat` (the default) takes the facts that hold at every occurrence,
/// as under `shared`: the meaning of a block does not depend on the mode. The sign-off of the
/// netlist with the block as a module passes.
#[test]
fn a_block_under_flat_takes_the_facts_that_every_occurrence_ties() {
    let reg = registry();
    let mut c = ctx(&reg, &[]);
    crate::synth_check::call(&reg, &mut c, "design.block", json!({"module": "leaf"})).unwrap();
    lower(&reg, &mut c).unwrap();
    let ir = bit(&c);
    assert!(
        ir.modules()
            .into_iter()
            .any(|m| ir.module_name(m) == "leaf"),
        "the block stays a module"
    );
    assert!(gates(&ir, "leaf") < 4, "{}", gates(&ir, "leaf"));
    steps(&reg, &mut c, &["map"]);
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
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

/// A group of equal content that saves less than the threshold is not merged: each module
/// keeps the constants of its own instances, as in the flat copy, and the copy puts both into
/// the top. The check compares the result.
#[test]
fn modules_below_the_threshold_stay_apart_and_are_copied() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(5));
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["modules_after"], 1, "{out}");
    assert_eq!(live_names(&bit(&c)), ["top"]);
    assert_eq!(gates(&bit(&c), "top"), 4);
    let note = notes(&mut c, "SYN0134");
    assert!(note[0].starts_with("0 modules merged"), "{note:?}");
    assert_eq!(notes(&mut c, "SYN0140"), Vec::<String>::new());
    let snap = c.db.snapshot();
    assert_eq!(
        snap.design.ext::<Tops>(&TOPS).unwrap().applied(),
        Vec::<u32>::new()
    );
    drop(snap);
    steps(&reg, &mut c, &["map"]);
    let out = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(out["outputs_different"], 0, "{out}");
}

/// The stage `dce` after a shared lowering: the constant that the instances tie is folded in the
/// leaf, and the sweep with the golden side runs.
#[test]
fn remove_unread_runs_on_the_folded_logic_of_a_shared_leaf() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(0));
    lower(&reg, &mut c).unwrap();
    let run = |c: &mut Ctx, p: Value| crate::synth_check::stage(&reg, c, "dce", p).unwrap();
    let out = run(&mut c, json!({}));
    assert_eq!(out["registers_removed"], 0, "{out}");
    assert!(gates(&bit(&c), "leaf") < 4);
}

// ---- the copy that stops at boundaries ----

/// Runs the commands in order, each with no parameters.
fn steps(reg: &Registry, c: &mut Ctx, ids: &[&str]) {
    for id in ids {
        call(reg, c, id, json!({}))
            .unwrap_or_else(|e| panic!("{id}: {} {}", e.code().as_str(), e.message));
    }
}

/// Runs the stage `id` of `synthesize` when it is one (`lower`, `dce`, `map`, `uniquify`), else
/// the registered command of that id.
fn call(reg: &Registry, c: &mut Ctx, id: &str, p: Value) -> Result<Value, Diagnostic> {
    if matches!(
        id,
        "lower" | "datapath" | "dce" | "logic_opt" | "map" | "uniquify" | "expand"
    ) {
        crate::synth_check::stage(reg, c, id, p)
    } else {
        crate::synth_check::call(reg, c, id, p)
    }
}

fn reg_of(ir: &mut WordIr, m: WModuleId, clk: ValueId, d: ValueId) -> ValueId {
    let op = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "q",
                clk,
                d,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    ValueId::new(ir.op_results(op).start)
}

/// `rleaf` and `rleaf_1` (equal content: a flop on `a`), and `top` with one instance of each,
/// `u0` and `u1`. The leaves have no gate.
fn reg_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let mut leaves = Vec::new();
    for name in ["rleaf", "rleaf_1"] {
        let m = ir.add_module(name).unwrap();
        let clk = input(&mut ir, m, "clk", 1);
        let a = input(&mut ir, m, "a", 1);
        let q = reg_of(&mut ir, m, clk, a);
        ir.add_op(
            m,
            OpSpec::Output {
                name: "y",
                value: q,
            },
            None,
            None,
        )
        .unwrap();
        leaves.push(m);
    }
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let a = input(&mut ir, top, "a", 1);
    for (k, callee) in leaves.into_iter().enumerate() {
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee,
                    name: &name,
                    args: &[clk, a],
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

/// `small(a, b) = a & b`; `mid(a, b)` has three gates of its own around one `small`; `wrap`
/// holds two `mid`s (`m1`, `m2`, with the inputs swapped); `top` holds one `wrap` (`w`). Gives
/// the IR, the top and the module IDs of `small`, `mid` and `wrap`.
fn deep_design() -> (WordIr, WModuleId, [WModuleId; 3]) {
    let mut ir = WordIr::new();
    let [small, mid, wrap] = deep_modules(&mut ir);
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 1);
    let b = input(&mut ir, top, "b", 1);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: wrap,
                name: "w",
                args: &[a, b],
            },
            None,
            None,
        )
        .unwrap();
    for (k, name) in ["y1", "y2"].into_iter().enumerate() {
        let v = ValueId::new(ir.op_results(u).start + u32::try_from(k).unwrap());
        ir.add_op(top, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    (ir, top, [small, mid, wrap])
}

/// `small`, `mid` (holds `small`) and `wrap` (two `mid`), the three modules below the top of
/// `deep_design`.
fn deep_modules(ir: &mut WordIr) -> [WModuleId; 3] {
    let small = ir.add_module("small").unwrap();
    let a = input(ir, small, "a", 1);
    let b = input(ir, small, "b", 1);
    let y = nary(ir, small, OpKind::And, &[a, b]);
    ir.add_op(
        small,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    let mid = ir.add_module("mid").unwrap();
    let a = input(ir, mid, "a", 1);
    let b = input(ir, mid, "b", 1);
    let u = ir
        .add_op(
            mid,
            OpSpec::Inst {
                callee: small,
                name: "s",
                args: &[a, b],
            },
            None,
            None,
        )
        .unwrap();
    let x = ValueId::new(ir.op_results(u).start);
    let p = nary(ir, mid, OpKind::Xor, &[x, a]);
    let q = nary(ir, mid, OpKind::Xor, &[x, b]);
    let y = nary(ir, mid, OpKind::And, &[p, q]);
    ir.add_op(
        mid,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    let wrap = ir.add_module("wrap").unwrap();
    let a = input(ir, wrap, "a", 1);
    let b = input(ir, wrap, "b", 1);
    let mut outs = Vec::new();
    for (name, args) in [("m1", [a, b]), ("m2", [b, a])] {
        let u = ir
            .add_op(
                wrap,
                OpSpec::Inst {
                    callee: mid,
                    name,
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        outs.push(ValueId::new(ir.op_results(u).start));
    }
    for (name, v) in ["y1", "y2"].into_iter().zip(outs) {
        ir.add_op(wrap, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    [small, mid, wrap]
}

fn inst_names(ir: &BitIr, module: &str) -> Vec<(String, String)> {
    let m = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == module)
        .unwrap();
    let mut v: Vec<(String, String)> = ir
        .insts_of(m)
        .into_iter()
        .map(|i| {
            (
                ir.str(ir.inst_name(i)).to_owned(),
                ir.module_name(ir.inst_callee(i)).to_owned(),
            )
        })
        .collect();
    v.sort();
    v
}

fn live_names(ir: &BitIr) -> Vec<String> {
    ir.modules()
        .into_iter()
        .map(|m| ir.module_name(m).to_owned())
        .collect()
}

/// The Verilog text of the design after the steps, written to a file.
fn verilog(reg: &Registry, c: &mut Ctx) -> String {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out.v");
    call(
        reg,
        c,
        "io.write_verilog",
        json!({"out": out, "hierarchy": "stored"}),
    )
    .unwrap();
    std::fs::read_to_string(out).unwrap()
}

/// A single module: `y = a + b` on two bits.
fn one_module() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    let y = nary(&mut ir, top, OpKind::Add, &[a, b]);
    ir.add_op(
        top,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    (ir, top)
}

/// The Verilog of a design after the whole synthesis flow with the fake workers.
fn flow_bytes(reg: &Registry, set: &[(&str, KnobValue)], d: (WordIr, WModuleId)) -> String {
    let rig = crate::synth_check::rig();
    let mut c = ctx_of(reg, set, d);
    rig.attach(&mut c);
    steps(reg, &mut c, &["lower", "dce", "logic_opt", "map"]);
    verilog(reg, &mut c)
}

/// Every instance copied (a threshold above every content) is the flat flow: the same netlist,
/// byte for byte, through the whole flow, with gates and two levels, and for one module.
#[test]
fn shared_with_every_instance_copied_gives_flat_bytes() {
    let reg = registry();
    let designs: [fn() -> (WordIr, WModuleId); 3] = [reg_design, deep_like, one_module];
    for design in designs {
        let flat = flow_bytes(&reg, &[], design());
        let shared_bytes = flow_bytes(&reg, &shared(1_000_000), design());
        assert_eq!(flat, shared_bytes);
    }
    // The flop names carry the instance paths.
    let a = flow_bytes(&reg, &shared(1_000_000), reg_design());
    assert!(a.contains("u0/q"), "{a}");
}

/// `hier.copy` copies a content that the threshold keeps shared: the boundary goes, the record
/// names the forced module, and the check proves the netlist. The same list under flat changes
/// nothing (a note), and a name that no module has is `SYN0141`.
#[test]
fn hier_copy_copies_a_content_the_threshold_keeps() {
    let reg = registry();
    let copy = |names: &[&str]| KnobValue::List(names.iter().map(|n| (*n).to_owned()).collect());
    let tops = |c: &Ctx| c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().clone();
    let mut kept = ctx(&reg, &shared(0));
    lower(&reg, &mut kept).unwrap();
    assert_eq!(tops(&kept).applied(), [0, 1]);
    assert_eq!(tops(&kept).forced_copy(), Vec::<u32>::new());

    let mut set = shared(0).to_vec();
    set.push(("hier.copy", copy(&["leaf"])));
    let mut c = ctx(&reg, &set);
    lower(&reg, &mut c).unwrap();
    // Both parameter sets of `leaf` (Word IR modules 0 and 1): the boundary is gone, the record says why.
    assert!(tops(&c).applied().is_empty(), "{:?}", tops(&c).applied());
    assert_eq!(tops(&c).forced_copy(), [0, 1]);
    let mut c = ctx(&reg, &set);
    steps(&reg, &mut c, &["lower", "map", "expand"]);
    let out = call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    assert_eq!(out["outputs_different"], 0, "{out}");

    // Under flat the list does nothing.
    let mut flat = ctx(&reg, &[("hier.copy", copy(&["leaf"]))]);
    lower(&reg, &mut flat).unwrap();
    let n = notes(&mut flat, "SYN0143");
    assert_eq!(n.len(), 1);
    assert!(
        n[0].contains("1 definition") && n[0].contains("flat"),
        "{}",
        n[0]
    );
    assert_eq!(tops(&flat).forced_copy(), Vec::<u32>::new());

    // A name that no module has stops the stage and leaves the design as it was.
    let mut bad = shared(0).to_vec();
    bad.push(("hier.copy", copy(&["nothing"])));
    let mut c = ctx(&reg, &bad);
    let e = lower(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0141", "{}", e.message);
    assert!(e.message.contains("nothing"), "{}", e.message);
}

/// A block named in `hier.copy` stays (`SYN0142` names it), and a list under a pipeline that
/// leaves out `merge_modules` is not read (`SYN0144`). A tri-state or `inout` module cannot be
/// named in a flow test: the Bit IR cannot instantiate one (`BIT0112`), so only a top has such a
/// port and a top is never copied; the guard on blocks is the same flag.
#[test]
fn hier_copy_leaves_a_block_and_says_when_it_is_not_read() {
    let reg = registry();
    let mut set = shared(0).to_vec();
    set.push(("hier.copy", KnobValue::List(vec!["leaf".to_owned()])));
    let mut c = ctx(&reg, &set);
    crate::synth_check::call(&reg, &mut c, "design.block", json!({"module": "leaf"})).unwrap();
    lower(&reg, &mut c).unwrap();
    let n = notes(&mut c, "SYN0142");
    assert_eq!(n.len(), 1);
    assert!(n[0].contains("`leaf`"), "{}", n[0]);
    let t = c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().clone();
    assert_eq!(t.applied(), [0, 1], "the block stays a boundary");
    assert_eq!(t.forced_copy(), Vec::<u32>::new());

    let mut c = ctx(&reg, &set);
    c.env.pipeline = Some(Arc::new(sc_api::pipeline::PipelinePlan {
        passes: ["port_constants", "inline"]
            .iter()
            .map(|n| sc_api::pipeline::PassPlan {
                name: (*n).to_owned(),
                options: Vec::new(),
                defaults: Vec::new(),
            })
            .collect(),
    }));
    lower(&reg, &mut c).unwrap();
    let n = notes(&mut c, "SYN0144");
    assert_eq!(n.len(), 1);
    assert!(
        n[0].contains("1 definition") && n[0].contains("merge_modules"),
        "{}",
        n[0]
    );
}

/// A name whose content the rule copies anyway changes nothing: the same netlist bytes and no
/// row in the record.
#[test]
fn hier_copy_of_a_content_the_rule_copies_anyway_changes_nothing() {
    let reg = registry();
    let bytes = |names: &[&str]| {
        let mut set = shared(1_000_000).to_vec();
        set.push((
            "hier.copy",
            KnobValue::List(names.iter().map(|n| (*n).to_owned()).collect()),
        ));
        let rig = crate::synth_check::rig();
        let mut c = ctx_of(&reg, &set, design());
        rig.attach(&mut c);
        steps(&reg, &mut c, &["lower", "dce", "logic_opt", "map"]);
        let forced =
            c.db.snapshot()
                .design
                .ext::<Tops>(&TOPS)
                .unwrap()
                .forced_copy();
        (verilog(&reg, &mut c), forced)
    };
    let (plain, none) = bytes(&[]);
    let (named, forced) = bytes(&["leaf"]);
    assert_eq!(plain, named);
    assert_eq!(none, Vec::<u32>::new());
    assert_eq!(forced, Vec::<u32>::new());
}

/// The forced flow is the same at one and eight threads, and an empty list is the flow without
/// it, byte for byte.
#[test]
fn hier_copy_is_deterministic_and_an_empty_list_changes_nothing() {
    let reg = registry();
    let list = |n: &[&str]| KnobValue::List(n.iter().map(|x| (*x).to_owned()).collect());
    let run = |threads: usize, names: &[&str]| {
        sc_kernel::run_at(threads, || {
            let mut set = shared(0).to_vec();
            set.push(("hier.copy", list(names)));
            let mut c = ctx_of(&reg, &set, deep_like());
            steps(&reg, &mut c, &["lower", "map"]);
            let record = format!("{:?}", c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap());
            (verilog(&reg, &mut c), record)
        })
        .unwrap()
    };
    assert_eq!(run(1, &["small"]), run(8, &["small"]));
    assert_eq!(run(1, &[]), {
        let mut c = ctx_of(&reg, &shared(0), deep_like());
        steps(&reg, &mut c, &["lower", "map"]);
        let record = format!("{:?}", c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap());
        (verilog(&reg, &mut c), record)
    });
}

/// A block stops the copy at any depth and a shared content keeps its instances: the wrap is
/// copied into the top, the `mid`s stay instances (a boundary of more than one occurrence), and
/// below them the `small` that is a block stays an instance in `mid`.
#[test]
fn copy_stops_at_blocks_and_shared_contents_at_any_depth() {
    let reg = registry();
    let (word, top, _) = deep_design();
    let mut c = ctx_of(&reg, &shared(3), (word, top));
    call(&reg, &mut c, "design.block", json!({"module": "small"})).unwrap();
    let lowered = call(&reg, &mut c, "lower", json!({})).unwrap();
    assert_eq!(lowered["modules"], 4, "{lowered}");
    let out = lowered["inline"].clone();
    let ir = bit(&c);
    // `wrap` has one occurrence and is copied into the top; its two `mid`s stay.
    assert_eq!(live_names(&ir), ["small", "mid", "top"], "{out}");
    assert_eq!(
        inst_names(&ir, "top"),
        [
            ("w/m1".to_owned(), "mid".to_owned()),
            ("w/m2".to_owned(), "mid".to_owned())
        ]
    );
    assert_eq!(
        inst_names(&ir, "mid"),
        [("s".to_owned(), "small".to_owned())]
    );
    assert_eq!(inst_names(&ir, "small"), []);
    assert_eq!(out["inlined"], true);
    // One parent was copied, the top: itself and the wrap.
    assert_eq!(out["occurrences"], 2, "{out}");
}

/// A module with an `inout` port is a boundary at any size (the copy would refuse it), so below
/// the default threshold it stays an instance with its wire while a plain module next to it is
/// copied: the stage `lower` with the boundaries the share plan computes.
#[test]
fn an_inout_content_stays_shared_below_the_threshold() {
    use sc_word::{Member, MemberOf};
    let mut ir = WordIr::new();
    let inst = |ir: &mut WordIr, m, callee, name: &str, args: &[ValueId]| {
        ir.add_op(m, OpSpec::Inst { callee, name, args }, None, None)
            .unwrap()
    };
    let out = |ir: &mut WordIr, m, name: &str, value| {
        ir.add_op(m, OpSpec::Output { name, value }, None, None)
            .unwrap();
    };
    let pad = ir.add_module("pad").unwrap();
    let a = input(&mut ir, pad, "a", 1);
    out(&mut ir, pad, "y", a);
    ir.add_inout(pad, "io", 1).unwrap();
    ir.add_attach(
        pad,
        "io",
        &[Member {
            of: MemberOf::Port { port: 0 },
            lo: 0,
            hi: 1,
        }],
    )
    .unwrap();
    let inner = ir.add_module("inner").unwrap();
    let a = input(&mut ir, inner, "a", 1);
    let y = nary(&mut ir, inner, OpKind::Not, &[a]);
    out(&mut ir, inner, "y", y);
    let wrap = ir.add_module("wrap").unwrap();
    let a = input(&mut ir, wrap, "a", 1);
    let n = inst(&mut ir, wrap, inner, "n", &[a]);
    let nv = ValueId::new(ir.op_results(n).start);
    out(&mut ir, wrap, "y", nv);
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 1);
    ir.add_inout(top, "io", 1).unwrap();
    let p = inst(&mut ir, top, pad, "p", &[a]);
    let w = inst(&mut ir, top, wrap, "w", &[a]);
    let po = ValueId::new(ir.op_results(p).start);
    let wo = ValueId::new(ir.op_results(w).start);
    let z = nary(&mut ir, top, OpKind::Xor, &[po, wo]);
    out(&mut ir, top, "y", z);
    ir.add_attach(
        top,
        "io",
        &[
            Member {
                of: MemberOf::Port { port: 0 },
                lo: 0,
                hi: 1,
            },
            Member {
                of: MemberOf::Pin { inst: p, pin: 0 },
                lo: 0,
                hi: 1,
            },
        ],
    )
    .unwrap();
    // The default threshold (1000 gates): the pad and the top are boundaries by their `inout`
    // port alone, the plain `wrap` and `inner` are not.
    let reg = registry();
    let mut c = ctx_of(
        &reg,
        &[("hier.mode", KnobValue::Str("shared".into()))],
        (ir, top),
    );
    let out = call(&reg, &mut c, "lower", json!({}))
        .unwrap_or_else(|e| panic!("{e:?} {:?}", c.env.events.take_sorted().0));
    assert_eq!(out["inline"]["inlined"], true, "{out}");
    let out = bit(&c);
    assert_eq!(live_names(&out), ["pad", "top"]);
    // `wrap` and `inner` are copied into the top; the pad stays an instance.
    assert_eq!(
        inst_names(&out, "top"),
        [("p".to_owned(), "pad".to_owned())]
    );
    let t = out
        .modules()
        .into_iter()
        .find(|&m| out.module_name(m) == "top")
        .unwrap();
    let wires = out.wires_of(t);
    assert_eq!(wires.len(), 1, "{wires:?}");
    assert!(matches!(wires[0].members[0], sc_bit::WireMember::Port(_)));
    let sc_bit::WireMember::InstPin { inst, port } = wires[0].members[1] else {
        panic!("{:?}", wires[0].members)
    };
    let pad = out.inst_callee(inst);
    assert_eq!(out.module_name(pad), "pad");
    assert_eq!(out.inouts_of(pad), [port]);
    let rec = c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().copied();
    assert_eq!(rec, Some(sc_synth::CopyMode::Shared));
}

/// `synth.check` after a shared flow compares each content once.
#[test]
fn check_claims_equal_distinct_contents() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(0));
    steps(&reg, &mut c, &["lower", "map"]);
    let out = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    // `leaf` and `leaf_1` merged: two contents (`leaf`, `top`) for three occurrences. The golden
    // `leaf_1` is compared on its own with the netlist `leaf`: three modules compared.
    assert_eq!(out["contents"], 2, "{out}");
    assert_eq!(out["occurrences"], 3, "{out}");
    assert_eq!(out["modules"], 3, "{out}");
    assert_eq!(out["outputs_different"], 0, "{out}");
    // A flat flow has one content and one occurrence.
    let mut f = ctx(&reg, &[]);
    steps(&reg, &mut f, &["lower", "map"]);
    let out = call(&reg, &mut f, "synth.check", json!({})).unwrap();
    assert_eq!(
        (out["contents"].as_u64(), out["occurrences"].as_u64()),
        (Some(1), Some(1))
    );
}

/// After the stage `uniquify` the copies are modules of their own: a wrong cell in one is found in
/// that copy, and the message names the content, its occurrences and the path of the first.
#[test]
fn a_wrong_cell_in_one_copy_is_named_by_path() {
    use sc_core::id::{InstId, NetId};
    use sc_core::names::NameLookup;
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), reg_design());
    steps(&reg, &mut c, &["lower", "map", "uniquify"]);
    // The data pin of the flop in the module of the instance `u1` moves to another net.
    let mut t = c.db.begin();
    let d = t.design();
    let u1 = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .find(|&i| d.inst_name(i) == "u1")
        .unwrap();
    let sc_db::MasterRef::Module(copy) = *d.insts.master.get(u1) else {
        panic!("u1 is not a module instance")
    };
    let copy_name = d.name(*d.modules.name.get(copy.raw())).to_owned();
    let flop = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == copy)
        .find(|&i| {
            d.pins_of(InstId::new(i))
                .iter()
                .any(|p| d.name(*d.pins.port.get(p.raw())) == "D")
        })
        .unwrap();
    let (pin, net) = d
        .pins_of(InstId::new(flop))
        .into_iter()
        .find(|p| d.name(*d.pins.port.get(p.raw())) == "D")
        .map(|p| (p, d.pins.net.get(p.raw()).unwrap()))
        .unwrap();
    let other = (0..d.nets.len())
        .map(NetId::new)
        .find(|n| {
            *d.nets.alive.get(n.raw())
                && *n != net
                && d.nets.constant_of(*n).is_none()
                && *d.nets.parent.get(n.raw()) == copy
        })
        .unwrap();
    t.connect(pin, Some(other)).unwrap();
    let _ = t.commit("edit");
    let e = call(&reg, &mut c, "synth.check", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "CHK0001", "{}", e.message);
    assert_eq!(e.payload["module"], copy_name.as_str(), "{}", e.message);
    assert!(
        e.message
            .ends_with(&format!("(content {copy_name}: 1 occurrence, first at u1)")),
        "{}",
        e.message
    );
}

/// The flat names of the cells of the top, sorted.
fn cell_names(c: &Ctx) -> Vec<String> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let top = d.top.unwrap();
    let mut v: Vec<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == top)
        .map(|i| d.inst_name(i).into_owned())
        .collect();
    v.sort();
    v
}

/// The instance paths of a shared flow, after the stage `uniquify` and `design.flatten`, are the
/// flat names of the flat flow.
#[test]
fn shared_names_match_flat_after_uniquify() {
    let reg = registry();
    let mut flat = ctx_of(&reg, &[], reg_design());
    steps(&reg, &mut flat, &["lower", "map"]);
    let mut sh = ctx_of(&reg, &shared(0), reg_design());
    steps(
        &reg,
        &mut sh,
        &["lower", "map", "uniquify", "design.flatten"],
    );
    let (a, b) = (cell_names(&flat), cell_names(&sh));
    assert!(a.iter().any(|n| n.starts_with("u0/")), "{a:?}");
    assert_eq!(a, b);
}

/// The flow after the mapping works on a shared netlist: the stage `uniquify`, `design.flatten`,
/// `floorplan.init`,
/// global placement, `timing.report` and the verilog writer.
#[test]
fn a_shared_netlist_runs_through_the_flow() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), reg_design());
    steps(&reg, &mut c, &["lower", "map", "uniquify"]);
    {
        let snap = c.db.snapshot();
        let d = &snap.design;
        let live = (0..d.modules.len())
            .filter(|&m| *d.modules.alive.get(m))
            .count();
        assert_eq!(live, 3, "top and one module for each of the two copies");
    }
    // The floorplan reads a flat design.
    steps(&reg, &mut c, &["design.flatten"]);
    let before = c.db.snapshot().epoch;
    let run = |c: &mut Ctx, id: &str, p: Value| {
        call(&reg, c, id, p).unwrap_or_else(|e| panic!("{id}: {} {}", e.code().as_str(), e.message))
    };
    run(
        &mut c,
        "floorplan.init",
        json!({
            "utilisation": 0.3, "aspect_ratio": 1.0, "core_margin_um": 2.0,
            "site": "unithd", "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
        }),
    );
    assert!(c.db.snapshot().epoch > before);
    run(&mut c, "place.global", json!({"init": "center"}));
    let dir = tempfile::tempdir().unwrap();
    run(
        &mut c,
        "timing.report",
        json!({
            "out_dir": dir.path().display().to_string(),
            "paths": 0, "paths_per_endpoint": 1, "digits": 3, "fanout": false, "cap": false,
            "nets": false, "summary": true, "paths_txt": false, "paths_json": false,
            "points": false, "endpoint_slacks": "none", "slack_bins": [0.0],
        }),
    );
    let text = verilog(&reg, &mut c);
    assert!(text.contains("u0/q") && text.contains("u1/q"), "{text}");
}

/// Flat synthesis dissolves the scope `u0`, and an SDC that is read after `lower` and names its
/// output pin `u0/y` gets the error of its own (`TIM0243`), not the error for a name that matches
/// nothing (`TIM0201`); a pin that no buffer holds for another reason (a query of a shape that
/// names no pin of a dissolved scope, stored before `lower`) is `TIM0241` and does not say
/// "after". The same pin of the design flattened from hierarchy, which keeps its border in the
/// record, resolves.
#[test]
fn a_pin_of_a_dissolved_scope_is_told_apart_from_a_name_that_matches_nothing() {
    let reg = registry();
    let report = |c: &mut Ctx, sdc: &str| {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("d.sdc");
        std::fs::write(&file, sdc).unwrap();
        call(&reg, c, "io.read_sdc", json!({"files": [file]})).unwrap();
        call(
            &reg,
            c,
            "timing.report",
            json!({
                "out_dir": dir.path().display().to_string(),
                "paths": 0, "paths_per_endpoint": 1, "digits": 3, "fanout": false,
                "cap": false, "nets": false, "summary": true, "paths_txt": false,
                "paths_json": false, "points": false, "endpoint_slacks": "none",
                "slack_bins": [0.0],
            }),
        )
    };
    let sdc = |pin: &str| {
        format!(
            "create_clock -name clk -period 10 [get_ports clk]\n\
             set_false_path -through [get_pins {pin}]\n"
        )
    };
    let mut c = ctx_of(&reg, &[], reg_design());
    steps(&reg, &mut c, &["lower", "map"]);
    assert_eq!(
        c.db.snapshot()
            .design
            .scopes
            .state_of(sc_core::id::ScopeId::new(1)),
        sc_db::hierarchy::ScopeState::Dissolved
    );
    let e = report(&mut c, &sdc("u0/y")).unwrap_err();
    assert_eq!(
        e.code().as_str(),
        "TIM0243",
        "{} {}",
        e.code().as_str(),
        e.message
    );
    assert!(e.message.contains("scope `u0`"), "{}", e.message);
    // The message says what to do: read the constraints before `lower`.
    assert!(
        e.message.contains("read the file before `lower`"),
        "{}",
        e.message
    );
    // The same pattern in a file read before `lower`, with a shape that names no pin of a
    // dissolved scope: `lower` kept nothing for it (`SYN1017`), and the error does not blame
    // the order.
    let mut c = ctx_of(&reg, &[], reg_design());
    read_sdc(
        &reg,
        &mut c,
        "create_clock -name clk -period 10 [get_ports clk]\n\
         set_false_path -through [get_pins -filter {direction == out} u0/y]\n",
    );
    steps(&reg, &mut c, &["lower", "map"]);
    let e = report_summary(&reg, &mut c).unwrap_err();
    assert_eq!(
        e.code().as_str(),
        "TIM0241",
        "{} {}",
        e.code().as_str(),
        e.message
    );
    assert!(!e.message.contains("after"), "{}", e.message);
    // A generated clock on the pin: the target is a pin pattern too.
    let mut c = ctx_of(&reg, &[], reg_design());
    steps(&reg, &mut c, &["lower", "map"]);
    let gen_sdc = "create_clock -name clk -period 10 [get_ports clk]\n\
                   create_generated_clock -name g -source [get_ports clk] -divide_by 1 \
                   [get_pins u0/y]\n";
    let e = report(&mut c, gen_sdc).unwrap_err();
    assert_eq!(
        e.code().as_str(),
        "TIM0243",
        "{} {}",
        e.code().as_str(),
        e.message
    );
    assert!(
        e.message.contains("create_generated_clock"),
        "{}",
        e.message
    );
    // A scope that is not in the record is the old error (a second design: the stored
    // constraints of the first one still hold the pin of `u0`).
    let mut c = ctx_of(&reg, &[], reg_design());
    steps(&reg, &mut c, &["lower", "map"]);
    let e = report(&mut c, &sdc("u9/y")).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0201", "{}", e.message);
}

/// A pin that the stored constraints name keeps its port bit as a kept buffer when flat
/// synthesis dissolves its scope; the same pin of the other instance, which no constraint names,
/// has none. The stage records the kept bit once, the step reports the count and the area, and
/// the clock the SDC names is on a pin of a real cell.
#[test]
fn a_pin_that_a_constraint_names_stays_a_kept_buffer() {
    let reg = registry();
    let mut c = ctx_of(&reg, &[], reg_design());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("d.sdc");
    std::fs::write(
        &file,
        "create_clock -name clk -period 10 [get_ports clk]\n\
         create_generated_clock -name g -source [get_ports clk] -divide_by 1 [get_pins u0/y]\n",
    )
    .unwrap();
    call(&reg, &mut c, "io.read_sdc", json!({"files": [file]})).unwrap();
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["pins_kept"], 1, "{out}");
    assert!(
        out["inline"]["pins_area_um2"].as_f64().unwrap() > 0.0,
        "{out}"
    );
    // The record holds the kept bit: the output bit 0 of the module of `u0`.
    let snap = c.db.snapshot();
    let tops = snap.design.ext::<Tops>(&TOPS).unwrap();
    assert_eq!(tops.pins().len(), 1, "{:?}", tops.pins());
    assert_eq!(tops.pins()[0].1, 1, "output bit 0 is code 1");
    drop(snap);
    steps(&reg, &mut c, &["map"]);
    let names = cell_names(&c);
    assert!(names.iter().any(|n| n == "u0/y$pin"), "{names:?}");
    assert!(
        !names.iter().any(|n| n.starts_with("u1/y$pin")),
        "{names:?}"
    );
    let snap = c.db.snapshot();
    let d = &snap.design;
    let kept: Vec<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i) && d.insts.keep_of(sc_core::id::InstId::new(i)))
        .map(|i| d.inst_name(i).into_owned())
        .filter(|n| n.contains("$pin"))
        .collect();
    assert_eq!(kept, ["u0/y$pin"]);
    // The stage `map` wrote one row of the record for the buffer: scope `u0` (a dissolved scope
    // of the record), the scalar output `y`, and the flat name of the cell.
    let snap = c.db.snapshot();
    let rec = snap.design.ext::<sc_db::HierRecord>(&sc_db::HIER).unwrap();
    assert_eq!(rec.buffers().len(), 1, "{:?}", rec.buffers());
    let b = &rec.buffers()[0];
    assert_eq!(
        sc_db::hierarchy::scope_path(&snap.design, b.inst),
        Some("u0")
    );
    assert_eq!(
        (rec.str(b.name), b.bit, b.dir, rec.str(b.cell)),
        ("y", None, 1, "u0/y$pin")
    );
}

/// A pin of an instance of a shared module that a constraint names: its bit takes no fact at any
/// occurrence of the module (here the constant that both instances tie), no buffer is made, and
/// the note `SYN0140` says what was kept out.
#[test]
fn a_named_pin_of_a_shared_instance_keeps_its_constant_out_of_the_module() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(0));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("d.sdc");
    std::fs::write(&file, "set_false_path -through [get_pins u0/flush]\n").unwrap();
    call(&reg, &mut c, "io.read_sdc", json!({"files": [file]})).unwrap();
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["pins_kept"], 0, "{out}");
    assert_eq!(gates(&bit(&c), "leaf"), 4, "the pin keeps the constant out");
    let note = notes(&mut c, "SYN0140");
    assert_eq!(note.len(), 1, "{note:?}");
    assert!(note[0].ends_with("flush[0]"), "{}", note[0]);
    // The pin is recorded once, for the survivor, and the golden side seals the whole group.
    let tops = c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().clone();
    assert_eq!(tops.pins().len(), 1, "{:?}", tops.pins());
    steps(&reg, &mut c, &["map"]);
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
}

/// One bit of a vector port: the row of the record has its bit, the cell is named by it, the
/// other bit has no buffer, and the SDC name `u0/y[1]` resolves to the buffer.
#[test]
fn a_named_bit_of_a_vector_port_has_its_bit_in_the_row() {
    let reg = registry();
    let mut c = ctx_of(&reg, &[], design());
    read_sdc(
        &reg,
        &mut c,
        "create_clock -name v -period 10\n\
         set_input_delay 1 -clock v [get_ports {a* b*}]\n\
         set_output_delay 1 -clock v [get_ports {y0* y1*}]\n\
         set_false_path -through [get_pins {u0/y[1]}]\n",
    );
    steps(&reg, &mut c, &["lower", "map"]);
    let names = cell_names(&c);
    assert!(names.iter().any(|n| n == "u0/y[1]$pin"), "{names:?}");
    assert!(!names.iter().any(|n| n.starts_with("u0/y[0]")), "{names:?}");
    let snap = c.db.snapshot();
    let rec = snap.design.ext::<sc_db::HierRecord>(&sc_db::HIER).unwrap();
    let rows: Vec<_> = rec
        .buffers()
        .iter()
        .map(|b| (rec.str(b.name), b.bit, b.dir, rec.str(b.cell)))
        .collect();
    assert_eq!(rows, [("y", Some(1), 1, "u0/y[1]$pin")]);
    drop(snap);
    // The pin resolves: the timer finds `u0/y[1]` and the report is made.
    report_summary(&reg, &mut c).unwrap();
}

/// `small(a, b) = a + b` (two bits); `mid(a, b)` holds one `small` and a few gates of its own;
/// `blk(a, b)` holds two `mid` (`m1`, `m2`) and one `small` (`s`); `top` holds two `blk`.
fn two_parents() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let small = ir.add_module("small").unwrap();
    let a = input(&mut ir, small, "a", 2);
    let b = input(&mut ir, small, "b", 2);
    let y = nary(&mut ir, small, OpKind::Add, &[a, b]);
    ir.add_op(
        small,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    let inst = |ir: &mut WordIr, m, callee, name: &str, args: &[ValueId]| {
        let u = ir
            .add_op(m, OpSpec::Inst { callee, name, args }, None, None)
            .unwrap();
        ValueId::new(ir.op_results(u).start)
    };
    let mid = ir.add_module("mid").unwrap();
    let a = input(&mut ir, mid, "a", 2);
    let b = input(&mut ir, mid, "b", 2);
    let x = inst(&mut ir, mid, small, "s", &[a, b]);
    let p = nary(&mut ir, mid, OpKind::Xor, &[x, a]);
    let q = nary(&mut ir, mid, OpKind::Xor, &[x, b]);
    let r = nary(&mut ir, mid, OpKind::And, &[p, q]);
    let y = nary(&mut ir, mid, OpKind::Xor, &[r, p]);
    ir.add_op(
        mid,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    let blk = ir.add_module("blk").unwrap();
    let a = input(&mut ir, blk, "a", 2);
    let b = input(&mut ir, blk, "b", 2);
    let m1 = inst(&mut ir, blk, mid, "m1", &[a, b]);
    let m2 = inst(&mut ir, blk, mid, "m2", &[b, a]);
    let s = inst(&mut ir, blk, small, "s", &[a, b]);
    let y = nary(&mut ir, blk, OpKind::Xor, &[m1, m2]);
    let y = nary(&mut ir, blk, OpKind::Xor, &[y, s]);
    ir.add_op(
        blk,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    let k1 = inst(&mut ir, top, blk, "k1", &[a, b]);
    let k2 = inst(&mut ir, top, blk, "k2", &[b, a]);
    ir.add_op(
        top,
        OpSpec::Output {
            name: "y1",
            value: k1,
        },
        None,
        None,
    )
    .unwrap();
    ir.add_op(
        top,
        OpSpec::Output {
            name: "y2",
            value: k2,
        },
        None,
        None,
    )
    .unwrap();
    (ir, top)
}

/// A block that holds a plain child (`small`) and a shared content (`mid`, which holds a
/// `small` too): two parents get a copy (`blk` and `mid`), each with its own regions, and the
/// shared `mid` inside the block stays an instance.
#[test]
fn a_block_holding_a_shared_content_and_a_plain_child_is_copied_in_two_plans() {
    let reg = registry();
    // `small` is used six times and saves too little at this threshold; `mid`, four times, saves enough.
    let mut c = ctx_of(&reg, &shared(28), two_parents());
    call(&reg, &mut c, "design.block", json!({"module": "blk"})).unwrap();
    let regions_before = c.db.snapshot().design.dp_regions.len();
    let lowered = call(&reg, &mut c, "lower", json!({})).unwrap();
    assert_eq!(lowered["modules"], 4, "{lowered}");
    let out = lowered["inline"].clone();
    let ir = bit(&c);
    assert_eq!(live_names(&ir), ["mid", "blk", "top"], "{out}");
    assert_eq!(
        inst_names(&ir, "blk"),
        [
            ("m1".to_owned(), "mid".to_owned()),
            ("m2".to_owned(), "mid".to_owned())
        ]
    );
    assert_eq!(
        inst_names(&ir, "top"),
        [
            ("k1".to_owned(), "blk".to_owned()),
            ("k2".to_owned(), "blk".to_owned())
        ]
    );
    assert_eq!(inst_names(&ir, "mid"), []);
    // Two plans: `blk` and `mid`; each copy of `small` made its own regions.
    assert_eq!(out["occurrences"], 4, "{out}");
    assert!(out["regions"].as_u64().unwrap() >= 2, "{out}");
    assert!(c.db.snapshot().design.dp_regions.len() > regions_before);
    // The flow goes on and the check passes.
    steps(&reg, &mut c, &["map"]);
    let checked = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(checked["contents"], 3, "{checked}");
    assert_eq!(checked["outputs_different"], 0, "{checked}");
}

/// A design, the block it declares (if any) and the knobs.
type Case<'a> = (
    fn() -> (WordIr, WModuleId),
    Option<&'a str>,
    &'a [(&'a str, KnobValue)],
);

/// The shared flow gives the same netlist at 1 and 8 threads, with two plans.
#[test]
fn the_shared_flow_is_the_same_at_one_and_eight_threads() {
    let reg = registry();
    let run = |threads: usize, (d, block, set): Case<'_>| {
        sc_kernel::run_at(threads, || {
            let mut c = ctx_of(&reg, set, d());
            if let Some(b) = block {
                call(&reg, &mut c, "design.block", json!({ "module": b })).unwrap();
            }
            steps(&reg, &mut c, &["lower", "map"]);
            verilog(&reg, &mut c)
        })
        .unwrap()
    };
    let (zero, eight) = (shared(0), shared(8));
    let deep: Case<'_> = (deep_like, None, &zero);
    assert_eq!(run(1, deep), run(8, deep));
    let two: Case<'_> = (two_parents, Some("blk"), &eight);
    assert_eq!(run(1, two), run(8, two));
}

fn deep_like() -> (WordIr, WModuleId) {
    let (ir, top, _) = deep_design();
    (ir, top)
}

/// The golden side of a shared lowering gives each member of a merged group the facts that the
/// netlist applied to its survivor: both parameter sets of the boundary are folded as the one
/// module in the netlist is.
#[test]
fn the_golden_side_gives_every_member_the_facts_of_its_survivor() {
    use sc_synth::{DatapathKnobs, DontUse, GoldMode, LowerOpts, MatchLib};
    let reg = registry();
    let mut c = ctx(&reg, &shared(0));
    steps(&reg, &mut c, &["lower"]);
    let snap = c.db.snapshot();
    let design = &snap.design;
    let libs = design.libs.as_deref().unwrap();
    let lib = MatchLib::new(libs, &DontUse::none()).unwrap();
    let golden = design.ext::<WordIr>(&sc_word::WORD_GOLDEN).unwrap();
    let opts = LowerOpts::for_golden(
        DatapathKnobs::default(),
        sc_synth::lower::prove::TreeProof::default(),
    );
    let g = sc_synth::golden_bit(
        golden,
        design,
        (libs, &lib),
        &opts,
        (GoldMode::Shared, sc_synth::golden_word::Undef::Fill),
        &sc_kernel::Job::default(),
        None,
    )
    .unwrap();
    let netlist = gates(design.ext::<BitIr>(&BIT).unwrap(), "leaf");
    assert!(netlist < 4, "the survivor keeps {netlist} gates");
    for name in ["leaf", "leaf_1"] {
        assert_eq!(gates(&g.bit, name), netlist, "golden {name}");
    }
    // The record: one group, one fact (the tied `flush` bit).
    let tops = design.ext::<Tops>(&TOPS).unwrap();
    assert_eq!(tops.groups().len(), 1, "{:?}", tops.groups());
    assert_eq!(tops.facts().len(), 1, "{:?}", tops.facts());
}

/// `design()` with the second instance of the leaf tying `flush` to an input: the group has no
/// constant at every occurrence, though the first member's instance alone does.
fn mixed_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let l0 = leaf(&mut ir, "leaf");
    let l1 = leaf(&mut ir, "leaf_1");
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    let f = input(&mut ir, top, "f", 1);
    let zero = constant(&mut ir, top, 1, 0);
    for (k, (callee, flush)) in [(l0, zero), (l1, f)].into_iter().enumerate() {
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee,
                    name: &name,
                    args: &[a, b, flush],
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

/// A merged group whose members meet different contexts: the netlist applies nothing to the
/// survivor, and the golden side applies nothing to either member (its own meet would fold the
/// first member), so `synth.check` passes.
#[test]
fn a_merged_group_with_different_contexts_passes_the_check() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), mixed_design());
    steps(&reg, &mut c, &["lower"]);
    let tops = c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().clone();
    assert_eq!(tops.groups().len(), 1);
    assert!(tops.facts().is_empty(), "{:?}", tops.facts());
    assert_eq!(gates(&bit(&c), "leaf"), 4);
    steps(&reg, &mut c, &["map"]);
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
}

/// After `expand` the netlist is one flat module, and the golden side of `synth.check` is copied
/// the same way (the record says the shared copy was expanded): a shared design passes.
#[test]
fn the_check_passes_after_the_expand_of_a_shared_design() {
    let reg = registry();
    let (ir, top, _) = deep_design();
    let mut c = ctx_of(&reg, &shared(0), (ir, top));
    steps(&reg, &mut c, &["lower", "map", "expand"]);
    assert_eq!(live_modules(&c), 1);
    let tops = c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().clone();
    assert_eq!(tops.copied(), Some(sc_synth::CopyMode::Expanded));
    let out = call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    assert_eq!(out["outputs_different"], 0, "{out}");
    // One undo takes back the expansion and the record of it.
    c.db.undo().unwrap();
    assert!(live_modules(&c) > 1);
    let tops = c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().clone();
    assert_eq!(tops.copied(), Some(sc_synth::CopyMode::Shared));
}

/// The same with a boundary that holds a path-named shared module (`gen_mux.wr/m1`).
#[test]
fn the_check_passes_after_the_expand_inside_a_boundary() {
    let reg = registry();
    let (ir, top, _) = boundary_design();
    let mut c = ctx_of(&reg, &shared(0), (ir, top));
    steps(&reg, &mut c, &["lower", "map", "expand"]);
    assert_eq!(live_modules(&c), 1);
    let out = call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    assert_eq!(out["outputs_different"], 0, "{out}");
}

/// A merged group whose members meet different contexts (#1849), after `expand`: the facts of
/// the group are the ones the netlist applied, and the golden side flat-inlines the same.
#[test]
fn a_merged_group_with_different_contexts_passes_the_check_after_the_expand() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), mixed_design());
    steps(&reg, &mut c, &["lower", "map", "expand"]);
    assert_eq!(live_modules(&c), 1);
    call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
}

/// `design.flatten` of a shared netlist records the expansion too, so the check that follows it
/// copies the golden side the same way.
#[test]
fn the_check_passes_after_design_flatten_of_a_shared_design() {
    let reg = registry();
    let (ir, top, _) = deep_design();
    let mut c = ctx_of(&reg, &shared(0), (ir, top));
    steps(&reg, &mut c, &["lower", "map"]);
    call(&reg, &mut c, "design.flatten", json!({})).unwrap();
    assert_eq!(live_modules(&c), 1);
    let tops = c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().clone();
    assert_eq!(tops.copied(), Some(sc_synth::CopyMode::Expanded));
    let out = call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    assert_eq!(out["outputs_different"], 0, "{out}");
}

/// A merged group with a fact (the `flush` bit both members tie), through the stages `lower`, `dce`,
/// `map` and `expand`, then the check: the record has the fact, and the golden side that is
/// copied flat applies it as the netlist did.
#[test]
fn the_check_passes_after_the_expand_with_recorded_facts() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(0));
    steps(&reg, &mut c, &["lower", "dce", "map", "expand"]);
    let tops = c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().clone();
    assert_eq!(tops.copied(), Some(sc_synth::CopyMode::Expanded));
    assert_eq!(tops.groups().len(), 1, "one merged group");
    assert!(!tops.facts().is_empty(), "{:?}", tops.facts());
    let out = call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    assert_eq!(out["outputs_different"], 0, "{out}");
}

/// A block stays a module through `expand`, and the golden side keeps it as a module too.
#[test]
fn the_check_passes_after_the_expand_with_a_block() {
    let reg = registry();
    let (ir, top, _) = deep_design();
    let mut c = ctx_of(&reg, &shared(0), (ir, top));
    call(&reg, &mut c, "design.block", json!({"module": "small"})).unwrap();
    steps(&reg, &mut c, &["lower", "map", "expand"]);
    assert!(live_modules(&c) >= 2);
    call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
}

/// The register `h` of `top`: reset to 0 by `rst` (asynchronous, active high) and loading 0, so it
/// only ever holds its reset value. Its output is the hold constant of the step `dce`.
fn held_register(ir: &mut WordIr, top: WModuleId, clk: ValueId, rst: ValueId) -> ValueId {
    let zero = constant(ir, top, 1, 0);
    let h = ir
        .add_op(
            top,
            OpSpec::Reg {
                name: "h",
                clk,
                d: zero,
                en: None,
                reset: Some(Reset {
                    kind: ResetKind::Async,
                    signal: rst,
                    value: zero,
                }),
            },
            None,
            None,
        )
        .unwrap();
    ValueId::new(ir.op_results(h).start)
}

/// An instance `name` of `callee` with the arguments `args` whose result is the output `out`.
fn instance(ir: &mut WordIr, top: WModuleId, callee: WModuleId, name: &str, args: &[ValueId]) {
    let u = ir
        .add_op(top, OpSpec::Inst { callee, name, args }, None, None)
        .unwrap();
    let y = ValueId::new(ir.op_results(u).start);
    let out = format!("y_{name}");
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

/// `leaf` and `leaf_1` (equal content, one instance each): the first ties `flush` to 0, the
/// second to the input `f`, so the merged group has no constant at every occurrence. `top` also
/// holds a register at its reset value and reads it: the hold step proves it.
fn held_mixed_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let l0 = leaf(&mut ir, "leaf");
    let l1 = leaf(&mut ir, "leaf_1");
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    let f = input(&mut ir, top, "f", 1);
    let rst = input(&mut ir, top, "rst", 1);
    let clk = input(&mut ir, top, "clk", 1);
    let zero = constant(&mut ir, top, 1, 0);
    let h = held_register(&mut ir, top, clk, rst);
    ir.add_op(
        top,
        OpSpec::Output {
            name: "q",
            value: h,
        },
        None,
        None,
    )
    .unwrap();
    instance(&mut ir, top, l0, "u0", &[a, b, zero]);
    instance(&mut ir, top, l1, "u1", &[a, b, f]);
    (ir, top)
}

/// One `leaf` with two instances that tie `flush` to the held register of `top`: after the hold
/// step both tie 0.
fn held_shared_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let l0 = leaf(&mut ir, "leaf");
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    let rst = input(&mut ir, top, "rst", 1);
    let clk = input(&mut ir, top, "clk", 1);
    let h = held_register(&mut ir, top, clk, rst);
    instance(&mut ir, top, l0, "u0", &[a, b, h]);
    instance(&mut ir, top, l0, "u1", &[a, b, h]);
    (ir, top)
}

/// The knobs that make the hold step run: the reset and the clock of the designs above.
fn hold_knobs() -> Vec<(&'static str, KnobValue)> {
    let mut set: Vec<(&'static str, KnobValue)> = shared(0).into_iter().collect();
    set.push((
        "equiv.resets",
        KnobValue::Map([("rst".to_owned(), "high".to_owned())].into()),
    ));
    set.push((
        "equiv.clock",
        KnobValue::List(vec!["clk".into(), "posedge".into()]),
    ));
    set
}

/// The hold step proves `h` and replaces it by its reset value, and the engine runs again on the
/// constants. A merged group whose members meet different contexts must be treated by that run
/// as the lowering treated it, on both sides: the golden side applies the record, not its own
/// meet (which folds the first member), so `synth.check` passes.
#[test]
fn a_hold_constant_in_a_merged_group_with_different_contexts_passes_the_check() {
    let reg = registry();
    let mut c = ctx_of(&reg, &hold_knobs(), held_mixed_design());
    steps(&reg, &mut c, &["lower", "dce"]);
    // The hold step ran (the register is gone), and the group took no new fact.
    assert_eq!(gates(&bit(&c), "leaf"), 4);
    steps(&reg, &mut c, &["map"]);
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
}

/// A hold constant folds into a port bit of an instance of a shared module that no constraint
/// names, and not into one that a constraint names: the pin keeps its meaning.
#[test]
fn a_hold_constant_does_not_fold_into_a_named_pin_of_a_shared_instance() {
    let reg = registry();
    // No constraint: both instances tie the hold constant, so the module folds `flush`.
    let mut c = ctx_of(&reg, &hold_knobs(), held_shared_design());
    steps(&reg, &mut c, &["lower", "dce"]);
    let folded = gates(&bit(&c), "leaf");
    assert!(folded < 4, "the hold constant did not reach the module");
    // A constraint names the pin at one instance: the whole module keeps the bit.
    let mut c = ctx_of(&reg, &hold_knobs(), held_shared_design());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("d.sdc");
    std::fs::write(&file, "set_false_path -through [get_pins u0/flush]\n").unwrap();
    call(&reg, &mut c, "io.read_sdc", json!({"files": [file]})).unwrap();
    steps(&reg, &mut c, &["lower", "dce"]);
    assert_eq!(gates(&bit(&c), "leaf"), 4, "the named pin folded");
    steps(&reg, &mut c, &["map"]);
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
}

/// `leaf` and `leaf_1` (equal content) with the outputs `y = a & b` and `z = a ^ b`; `top` has one
/// instance of each, reads `y` of both, and reads `z` of the second only when `read_second`.
fn unread_group_design(read_second: bool) -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let mut leaves = Vec::new();
    for name in ["leaf", "leaf_1"] {
        let m = ir.add_module(name).unwrap();
        let a = input(&mut ir, m, "a", 2);
        let b = input(&mut ir, m, "b", 2);
        let y = nary(&mut ir, m, OpKind::And, &[a, b]);
        let z = nary(&mut ir, m, OpKind::Xor, &[a, b]);
        for (n, v) in [("y", y), ("z", z)] {
            ir.add_op(m, OpSpec::Output { name: n, value: v }, None, None)
                .unwrap();
        }
        leaves.push(m);
    }
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    for (k, callee) in leaves.into_iter().enumerate() {
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee,
                    name: &name,
                    args: &[a, b],
                },
                None,
                None,
            )
            .unwrap();
        for (j, o) in ["y", "z"].into_iter().enumerate() {
            if j == 1 && !(read_second && k == 1) {
                continue;
            }
            let v = ValueId::new(ir.op_results(u).start + u32::try_from(j).unwrap());
            let out = format!("{o}{k}");
            ir.add_op(
                top,
                OpSpec::Output {
                    name: &out,
                    value: v,
                },
                None,
                None,
            )
            .unwrap();
        }
    }
    (ir, top)
}

/// The stage `dce` on a merged group whose output no instance reads: the netlist walks the one
/// merged module and the golden side each member, so the walk does not cross the group, and
/// `synth.check` passes.
#[test]
fn dce_on_a_merged_group_with_an_output_no_instance_reads_passes_the_check() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), unread_group_design(false));
    steps(&reg, &mut c, &["lower", "dce", "map"]);
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
}

/// The same with an output that only the second member's instance reads: the merged module is
/// read through it, and the first member's golden copy must keep the logic too.
#[test]
fn dce_on_a_merged_group_with_an_output_one_instance_reads_passes_the_check() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), unread_group_design(true));
    steps(&reg, &mut c, &["lower", "dce", "map"]);
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
}

/// Replaces the record of `Tops` with `edit` of it.
fn edit_tops(c: &mut Ctx, edit: impl FnOnce(&Tops) -> Tops) {
    let tops = edit(c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap());
    let mut t = c.db.begin();
    t.set_extension(Arc::new(tops)).unwrap();
    let _ = t.commit("record");
}

/// The record is what makes the golden side fold the members as the netlist folds the survivor:
/// without its facts the golden side keeps the logic that the netlist folded, and the check
/// reports the difference.
#[test]
fn the_check_needs_the_recorded_facts() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(0));
    steps(&reg, &mut c, &["lower", "map"]);
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
    edit_tops(&mut c, |t| t.with_facts(&[]));
    let e = call(&reg, &mut c, "synth.check", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "CHK0001", "{}", e.message);
}

/// A recorded fact does not justify itself: a fact that does not hold at an instance of a member
/// is refused by the premises that the golden side reads again.
#[test]
fn a_recorded_fact_that_does_not_hold_is_refused() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), mixed_design());
    steps(&reg, &mut c, &["lower", "map"]);
    // The group claims that `flush` (input bit 4: `a` and `b` are two bits each) is 0 at every
    // instance; the second member's instance ties it to the input `f`.
    let survivor = c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().groups()[0].1;
    edit_tops(&mut c, |t| {
        t.with_facts(&[(
            survivor,
            sc_synth::PortFact::Tied {
                index: 4,
                value: false,
            },
        )])
    });
    let e = call(&reg, &mut c, "synth.check", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0122", "{}", e.message);
}

/// The stage `lower` records what it copied and `synth.check` reads the record: a check in the other
/// `hier.mode` is `SYN1118`, and a lowering again records its own copy.
#[test]
fn the_check_reads_the_record_of_the_copy() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(0));
    let copied = |c: &Ctx| c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().copied();
    steps(&reg, &mut c, &["lower"]);
    assert_eq!(copied(&c), Some(sc_synth::CopyMode::Shared));
    steps(&reg, &mut c, &["map"]);
    assert_eq!(copied(&c), Some(sc_synth::CopyMode::Shared));
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
    c.env
        .knobs
        .insert("hier.mode".into(), KnobValue::Str("flat".into()));
    let e = call(&reg, &mut c, "synth.check", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1118", "{}", e.message);
    assert!(
        e.message.contains("hier.mode = shared") && e.message.contains("is flat now"),
        "{}",
        e.message
    );
    steps(&reg, &mut c, &["lower"]);
    assert_eq!(copied(&c), Some(sc_synth::CopyMode::Flat));
}

/// `design()` plus `wrap`: two flops `q1` and `q2` on the same input (an equal pair), each read by
/// an output, and one instance `w` of it in `top`. `wrap` has one occurrence, so it is no
/// boundary and the stage `lower` copies it into `top`; `leaf` stays a boundary.
fn pair_design() -> (WordIr, WModuleId) {
    let (mut ir, top) = design();
    let wrap = ir.add_module("wrap").unwrap();
    let clk = input(&mut ir, wrap, "clk", 1);
    let a = input(&mut ir, wrap, "a", 1);
    for (name, out) in [("q1", "y1"), ("q2", "y2")] {
        let op = ir
            .add_op(
                wrap,
                OpSpec::Reg {
                    name,
                    clk,
                    d: a,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        let q = ValueId::new(ir.op_results(op).start);
        ir.add_op(
            wrap,
            OpSpec::Output {
                name: out,
                value: q,
            },
            None,
            None,
        )
        .unwrap();
    }
    let clk = input(&mut ir, top, "clk", 1);
    let c = input(&mut ir, top, "c", 1);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: wrap,
                name: "w",
                args: &[clk, c],
            },
            None,
            None,
        )
        .unwrap();
    for (k, name) in ["z1", "z2"].into_iter().enumerate() {
        let v = ValueId::new(ir.op_results(u).start + u32::try_from(k).unwrap());
        ir.add_op(top, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    (ir, top)
}

/// The whole shared flow with the register correspondence on (the default):
/// The stage `lower` copies `wrap` into `top` and the stage `dce` merges the equal pair in
/// the copy. `synth.check` finds the recorded relation at its occurrence in the copy, and the
/// relation reaches the record for sign-off by its flat name.
#[test]
fn a_relation_inside_a_copied_module_is_checked_and_recorded() {
    let reg = registry();
    let mut set = shared(0).to_vec();
    set.push((
        "equiv.clock",
        KnobValue::List(vec!["clk".to_owned(), "posedge".to_owned()]),
    ));
    let mut c = ctx_of(&reg, &set, pair_design());
    steps(&reg, &mut c, &["lower"]);
    let first = call(&reg, &mut c, "dce", json!({})).unwrap();
    assert_eq!(first["seq"]["merged"], 1, "{first}");
    let unrecorded = notes(&mut c, "SYN0608");
    steps(&reg, &mut c, &["map"]);
    let out = call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
    assert_eq!(out["outputs_different"], 0, "{out}");
    let snap = c.db.snapshot();
    let rec = snap
        .design
        .ext::<sc_synth::EquivRecord>(&sc_synth::EQUIV_RECORD)
        .map(sc_synth::EquivRecord::rows)
        .unwrap_or_default();
    let named: Vec<(String, String)> = rec.into_iter().map(|r| (r.a, r.b)).collect();
    assert_eq!(
        named,
        [("w/q2".to_owned(), "w/q1".to_owned())],
        "the relation by its flat golden names"
    );
    assert!(unrecorded.is_empty(), "{unrecorded:?}");
}

/// `mid` and `mid_1` (equal content: an instance `l` of `leaf` or `leaf_1` and `y = l ^ a`),
/// `top` with one instance of each. At threshold 0 the leaves merge, and then the mids.
fn nested_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let leaves = [leaf(&mut ir, "leaf"), leaf(&mut ir, "leaf_1")];
    let mut mids = Vec::new();
    for (name, callee) in ["mid", "mid_1"].into_iter().zip(leaves) {
        let m = ir.add_module(name).unwrap();
        let a = input(&mut ir, m, "a", 2);
        let b = input(&mut ir, m, "b", 2);
        let zero = constant(&mut ir, m, 1, 0);
        let u = ir
            .add_op(
                m,
                OpSpec::Inst {
                    callee,
                    name: "l",
                    args: &[a, b, zero],
                },
                None,
                None,
            )
            .unwrap();
        let x = ValueId::new(ir.op_results(u).start);
        let y = nary(&mut ir, m, OpKind::Xor, &[x, a]);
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
        mids.push(m);
    }
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    for (k, callee) in mids.into_iter().enumerate() {
        let name = format!("m{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee,
                    name: &name,
                    args: &[a, b],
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

/// Two levels of merged members: `mid_1` and the `leaf_1` inside it have no module of their own
/// in the netlist. Each golden member is compared on its own with the survivor its instance
/// names there: `mid_1` with `mid` through the top, `leaf_1` with `leaf` through `mid`.
#[test]
fn a_nested_merge_passes_the_check_and_each_member_is_compared() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), nested_design());
    steps(&reg, &mut c, &["lower", "map"]);
    assert_eq!(live_names(&bit(&c)), ["leaf", "mid", "top"]);
    let out = call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
    assert_eq!(out["outputs_different"], 0, "{out}");
    // Three contents in the netlist, five golden modules compared: one compare per member.
    assert_eq!(out["contents"], 3, "{out}");
    assert_eq!(out["modules"], 5, "{out}");
}

/// `pa` (`y = a & b`) and `pb` (`y = a | b`), each with two instances in `top`: two different
/// boundaries.
fn different_pair() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let mut leaves = Vec::new();
    for (name, kind) in [("pa", OpKind::And), ("pb", OpKind::Or)] {
        let m = ir.add_module(name).unwrap();
        let a = input(&mut ir, m, "a", 2);
        let b = input(&mut ir, m, "b", 2);
        let y = nary(&mut ir, m, kind, &[a, b]);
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
        leaves.push(m);
    }
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    for (k, callee) in [leaves[0], leaves[0], leaves[1], leaves[1]]
        .into_iter()
        .enumerate()
    {
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee,
                    name: &name,
                    args: &[a, b],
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

/// A merge whose compare wrongly calls `pa` and `pb` equal (`same_body` says yes for two
/// different modules): the netlist has `pa` in place of `pb`. `synth.check` does not trust the
/// merge: the golden `pb` is compared on its own with the netlist `pa` and differs.
#[test]
fn a_wrong_merge_is_found_by_the_compare_of_the_member() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), different_pair());
    steps(&reg, &mut c, &["lower"]);
    // Both stay apart in a correct merge.
    assert_eq!(live_names(&bit(&c)), ["pa", "pb", "top"]);
    let mut ir = bit(&c);
    let mut class = vec![0u32; ir.modules().iter().map(|m| m.index() + 1).max().unwrap()];
    let top = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == "top")
        .unwrap();
    class[top.index()] = 1;
    let dp = c.db.snapshot().design.dp_regions.clone();
    let report = sc_bit::merge::merge_equal_with_wrong_compare(
        &mut ir,
        &sc_synth::inline::KernelPar,
        &dp,
        &class,
    );
    assert_eq!(report.merged, 1, "{report:?}");
    let mut t = c.db.begin();
    t.set_extension(Arc::new(ir)).unwrap();
    let _ = t.commit("wrong merge");
    steps(&reg, &mut c, &["map"]);
    let e = call(&reg, &mut c, "synth.check", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "CHK0001", "{}", e.message);
    assert!(
        e.message.contains("module pa (the Word IR module pb)"),
        "{}",
        e.message
    );
}

// ---- the stage `lower` inlines ----

/// Under `hier.mode = flat` (the default) the command leaves one module, and the flow after it
/// maps and checks that module.
#[test]
fn lower_inlines_under_flat() {
    let reg = registry();
    let rig = crate::synth_check::rig();
    let mut c = ctx(&reg, &[]);
    rig.attach(&mut c);
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["modules"], 3, "{out}");
    assert_eq!(out["inline"]["inlined"], true, "{out}");
    assert_eq!(out["inline"]["occurrences"], 3, "{out}");
    assert_eq!(out["inline"]["modules_before"], 3, "{out}");
    assert_eq!(out["inline"]["modules_after"], 1, "{out}");
    assert_eq!(live_names(&bit(&c)), ["top"]);
    steps(&reg, &mut c, &["map"]);
    let checked = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(checked["outputs_different"], 0, "{checked}");
}

/// Under `shared` the boundaries stay and everything else is copied: `wrap` goes into `top`,
/// the two instances of `leaf` stay.
#[test]
fn lower_inlines_all_but_the_boundaries_under_shared() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), pair_design());
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["inlined"], true, "{out}");
    assert_eq!(out["inline"]["modules_before"], 3, "{out}");
    assert_eq!(out["inline"]["modules_after"], 2, "{out}");
    let ir = bit(&c);
    assert_eq!(live_names(&ir), ["leaf", "top"]);
    assert_eq!(
        inst_names(&ir, "top"),
        [
            ("u0".to_owned(), "leaf".to_owned()),
            ("u1".to_owned(), "leaf".to_owned())
        ]
    );
    let rec = c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().copied();
    assert_eq!(rec, Some(sc_synth::CopyMode::Shared));
}

/// A design of one module has nothing to copy, and the record of the copy is still made, so
/// `synth.check` does not report `SYN1118` or `SYN1117`.
#[test]
fn a_flat_design_without_instances_checks() {
    let reg = registry();
    let rig = crate::synth_check::rig();
    let mut c = ctx_of(&reg, &[], one_module());
    rig.attach(&mut c);
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["modules_after"], 1, "{out}");
    let rec = c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().copied();
    assert_eq!(rec, Some(sc_synth::CopyMode::Flat));
    steps(&reg, &mut c, &["map"]);
    let checked = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(checked["outputs_different"], 0, "{checked}");
}

/// The lowering and the copy are one commit: one undo takes back both and the record.
#[test]
fn undo_of_lower_takes_back_the_inlining() {
    let reg = registry();
    let mut c = marked_ctx(&reg, mul_pair(false, false));
    let regions = c.db.snapshot().design.dp_regions.len();
    lower(&reg, &mut c).unwrap();
    assert_eq!(bit(&c).modules().len(), 1);
    assert!(c.db.snapshot().design.dp_regions.len() > regions);
    c.db.undo().unwrap();
    let snap = c.db.snapshot();
    // The regions of the lowering and of the copy are gone with the Bit IR.
    assert_eq!(snap.design.dp_regions.len(), regions);
    assert!(snap.design.ext::<BitIr>(&BIT).is_none());
    assert_eq!(snap.design.ext::<Tops>(&TOPS).unwrap().copied(), None);
}

/// A block is a kept scope under the default policy: the copy stops at it and nothing is
/// refused. Here the top holds nothing but blocks, so there is nothing to copy; the record is
/// still the flat copy, and the check makes the same copy.
#[test]
fn a_block_keeps_its_scope_under_the_default_policy() {
    let reg = registry();
    let mut c = ctx(&reg, &[]);
    call(&reg, &mut c, "design.block", json!({"module": "leaf"})).unwrap();
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["modules_after"], 3, "{out}");
    let names = live_names(&bit(&c));
    assert!(
        names.contains(&"top".to_owned()) && names.iter().any(|n| n.starts_with("leaf")),
        "{names:?}"
    );
    let snap = c.db.snapshot();
    assert_eq!(
        snap.design.ext::<Tops>(&TOPS).unwrap().copied(),
        Some(sc_synth::CopyMode::Flat)
    );
    drop(snap);
    steps(&reg, &mut c, &["map"]);
    let out = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(out["outputs_different"], 0, "{out}");
}

/// With the flat policy a block below the top stays an instance and the other instances are
/// copied into the top as in the flat copy; the stage records the flat copy.
#[test]
fn flat_with_a_block_copies_the_top_and_keeps_the_block() {
    let reg = registry();
    let (word, top, _) = deep_design();
    let mut c = ctx_of(&reg, &[], (word, top));
    call(&reg, &mut c, "design.block", json!({"module": "small"})).unwrap();
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["inlined"], true, "{out}");
    // `wrap` and the two `mid`s are copied into the top; the `small` of each stays an instance.
    let ir = bit(&c);
    assert_eq!(live_names(&ir), ["small", "top"]);
    assert_eq!(
        inst_names(&ir, "top"),
        [
            ("w/m1/s".to_owned(), "small".to_owned()),
            ("w/m2/s".to_owned(), "small".to_owned())
        ]
    );
    let snap = c.db.snapshot();
    assert_eq!(
        snap.design.ext::<Tops>(&TOPS).unwrap().copied(),
        Some(sc_synth::CopyMode::Flat)
    );
}

/// The modules below a block are copied into it, as in the shared copy: the block `mid` keeps
/// its instances in the top, and its own `small` is copied into it. The check compares both.
#[test]
fn flat_with_a_block_copies_the_modules_below_the_block_into_it() {
    let reg = registry();
    let (word, top, _) = deep_design();
    let mut c = ctx_of(&reg, &[], (word, top));
    call(&reg, &mut c, "design.block", json!({"module": "mid"})).unwrap();
    lower(&reg, &mut c).unwrap();
    let ir = bit(&c);
    assert_eq!(live_names(&ir), ["mid", "top"]);
    assert_eq!(inst_names(&ir, "mid"), []);
    assert_eq!(
        inst_names(&ir, "top"),
        [
            ("w/m1".to_owned(), "mid".to_owned()),
            ("w/m2".to_owned(), "mid".to_owned())
        ]
    );
    steps(&reg, &mut c, &["map"]);
    let out = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(out["outputs_different"], 0, "{out}");
}

/// A block that is the top, or is not below it, changes nothing: the copy is the flat copy.
#[test]
fn a_block_at_the_top_changes_nothing() {
    let reg = registry();
    let mut c = ctx(&reg, &[]);
    call(&reg, &mut c, "design.block", json!({"module": "top"})).unwrap();
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["modules_after"], 1, "{out}");
    assert_eq!(live_names(&bit(&c)), ["top"]);
    let snap = c.db.snapshot();
    assert_eq!(
        snap.design.ext::<Tops>(&TOPS).unwrap().copied(),
        Some(sc_synth::CopyMode::Flat)
    );
}

/// A hierarchy pin that a constraint names outside the block keeps its buffer, as in the flat
/// copy: the pin of `u0`, with the block `u1` kept next to it.
#[test]
fn flat_with_a_block_keeps_the_pin_buffer_outside_the_block() {
    let reg = registry();
    let (word, top, _) = deep_design();
    let mut c = ctx_of(&reg, &[], (word, top));
    read_sdc(
        &reg,
        &mut c,
        "create_clock -name v -period 10\n\
         set_false_path -through [get_pins w/m1/y]\n",
    );
    call(&reg, &mut c, "design.block", json!({"module": "small"})).unwrap();
    steps(&reg, &mut c, &["lower", "map"]);
    let names = cell_names(&c);
    assert!(names.iter().any(|n| n == "w/m1/y$pin"), "{names:?}");
    assert!(names.iter().any(|n| n == "w/m1/s"), "{names:?}");
}

/// The copy of the stage `lower` is what it recorded, never the blocks of the design now: a
/// block made after the stage does not change the check.
#[test]
fn a_block_made_after_lower_does_not_change_the_check() {
    let reg = registry();
    let mut c = ctx(&reg, &[]);
    steps(&reg, &mut c, &["lower", "map"]);
    call(&reg, &mut c, "design.block", json!({"module": "leaf"})).unwrap();
    let out = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(out["outputs_different"], 0, "{out}");
}

/// With the flat policy and a block the netlist has several modules, and the stage `map` writes
/// the scopes that the copy dissolved (the top's own) and the record of them: the block stays one
/// instance, so the scope `w/m1/s` of the instance of the block is not one.
#[test]
fn flat_with_a_block_writes_the_scopes_after_map() {
    let reg = registry();
    let (word, top, _) = deep_design();
    let mut c = ctx_of(&reg, &[], (word, top));
    call(&reg, &mut c, "design.block", json!({"module": "small"})).unwrap();
    steps(&reg, &mut c, &["lower", "map"]);
    let snap = c.db.snapshot();
    let d = &snap.design;
    assert!(sc_db::hierarchy::scoped(d).is_some());
    let paths: Vec<&str> = sc_db::TopScopes::of(d).iter().map(|h| h.path).collect();
    assert_eq!(paths, ["", "w", "w/m1", "w/m2"], "{paths:?}");
    assert!(
        sc_db::TopScopes::of(d)
            .iter()
            .skip(1)
            .all(|h| h.state == sc_db::hierarchy::ScopeState::Dissolved)
    );
}

/// The whole default `synthesize` under the flat policy with one block: the copy stops at the
/// block, the check compares each module, and the written Verilog keeps the block as a module
/// with its instances.
#[test]
fn a_block_goes_through_the_default_synthesize_check_and_writer() {
    let reg = registry();
    let (word, top, _) = deep_design();
    let mut c = ctx_of(&reg, &[], (word, top));
    for (k, v) in [
        ("synth.wire.site", KnobValue::List(vec!["unithd".into()])),
        (
            "synth.wire.io_layers_horizontal",
            KnobValue::List(vec!["met3".into()]),
        ),
        (
            "synth.wire.io_layers_vertical",
            KnobValue::List(vec!["met2".into()]),
        ),
    ] {
        c.env.knobs.insert(k.to_owned(), v);
    }
    read_sdc(&reg, &mut c, "create_clock -name v -period 10\n");
    call(&reg, &mut c, "design.block", json!({"module": "small"})).unwrap();
    crate::synth_check::call(&reg, &mut c, "synthesize", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    let out = call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    assert_eq!(out["outputs_different"], 0, "{out}");
    let v = verilog(&reg, &mut c);
    assert!(
        v.contains("module small") && v.contains("module top"),
        "{v}"
    );
    assert!(v.contains(r"\small  \w/m1/s "), "{v}");
    // The cells that the steps after the map add (buffers, ties) belong to the scope of the block
    // they serve, so their names have its path (`w/m1/g<k>`), where they were top-level `g<k>`
    // before a scope was a column of the design. The bytes are pinned to make that change plain.
    assert_eq!(
        blake3::hash(v.as_bytes()).to_hex().to_string(),
        PIN_BLOCK_SYNTHESIZE,
        "the written Verilog changed:\n{v}"
    );
}

const PIN_BLOCK_SYNTHESIZE: &str =
    "1b7912bbab1726e9afd0cda3e73c56125282ea49e04671e272da2e5030b5d9b3";

/// The Verilog of a flat synthesis with scopes, without and with a block, in the bytes it had
/// before the scope of a cell was a column.
#[test]
fn the_bytes_of_a_flat_body_with_scopes_are_pinned() {
    let pinned = |text: &str, want: &str| {
        let got = blake3::hash(text.as_bytes()).to_hex().to_string();
        assert_eq!(got, want, "the written Verilog changed:\n{text}");
    };
    let reg = registry();
    let (word, top, _) = deep_design();
    let mut c = ctx_of(&reg, &[], (word, top));
    steps(&reg, &mut c, &["lower", "map"]);
    pinned(&verilog(&reg, &mut c), PIN_FLAT_BODY);
    let (word, top, _) = deep_design();
    let mut c = ctx_of(&reg, &[], (word, top));
    call(&reg, &mut c, "design.block", json!({"module": "small"})).unwrap();
    steps(&reg, &mut c, &["lower", "map"]);
    pinned(&verilog(&reg, &mut c), PIN_FLAT_BLOCK);
}

const PIN_FLAT_BODY: &str = "b2f485f121e447e25319672a6dd0b0947d3c5992d55f6988642d5ba8ca190788";
const PIN_FLAT_BLOCK: &str = "c5497b740aa76cb5311196b7eec81ee61f87d7fcdf47366c23f9448576b12ac7";

/// #1549: a module that is no boundary (`wrap`, one occurrence) holds two instances of a shared
/// one (`mid`); the partial copy of the stage `lower` names them by their path (`w/m1`, `w/m2`),
/// and the stage `expand` expands them, so the netlist is one flat module and the timing reads it.
#[test]
fn expand_flattens_a_shared_module_that_sits_in_a_copied_one() {
    let reg = registry();
    let (ir, top, _) = deep_design();
    let mut c = ctx_of(&reg, &shared(0), (ir, top));
    steps(&reg, &mut c, &["lower", "map"]);
    assert!(live_modules(&c) > 1);
    let out = call(&reg, &mut c, "expand", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    assert!(out["scopes"].as_u64().unwrap() > 0, "{out}");
    assert_eq!(live_modules(&c), 1);
    assert!(
        cell_names(&c).iter().any(|n| n.starts_with("w/m1/")),
        "{:?}",
        cell_names(&c)
    );
    report_summary(&reg, &mut c).unwrap();
}

/// `top` holds two instances of `outer` (a boundary), which holds `gen_mux.wr` (`wrap` of
/// `deep_design`: no boundary, no gate of its own) with two shared `mid`. The inline of `wrap`
/// into the body of `outer` names the instances of `mid` by their path in that body
/// (`gen_mux.wr/m1`), a path that is in the scope table of `outer`, not of the top.
fn boundary_design() -> (WordIr, WModuleId, [WModuleId; 3]) {
    let mut ir = WordIr::new();
    let [small, mid, wrap] = deep_modules(&mut ir);
    let outer = ir.add_module("outer").unwrap();
    let a = input(&mut ir, outer, "a", 1);
    let b = input(&mut ir, outer, "b", 1);
    let u = ir
        .add_op(
            outer,
            OpSpec::Inst {
                callee: wrap,
                name: "gen_mux.wr",
                args: &[a, b],
            },
            None,
            None,
        )
        .unwrap();
    let r = ir.op_results(u).start;
    let (y1, y2) = (ValueId::new(r), ValueId::new(r + 1));
    let g = nary(&mut ir, outer, OpKind::Xor, &[y1, y2]);
    let h = nary(&mut ir, outer, OpKind::And, &[g, a]);
    ir.add_op(
        outer,
        OpSpec::Output {
            name: "y",
            value: h,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("topm").unwrap();
    let a = input(&mut ir, top, "a", 1);
    let b = input(&mut ir, top, "b", 1);
    let mut outs = Vec::new();
    for (name, args) in [("o1", [a, b]), ("o2", [b, a])] {
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: outer,
                    name,
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        outs.push(ValueId::new(ir.op_results(u).start));
    }
    for (name, v) in ["y1", "y2"].into_iter().zip(outs) {
        ir.add_op(top, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    (ir, top, [small, mid, outer])
}

/// The shape of #1850: the stage `expand` of a boundary module that holds a path-named instance
/// of a shared module expands it in the scope of the boundary's own copy (`outer/gen_mux.wr`),
/// and the instances of the top below it, to one flat module.
#[test]
fn expand_flattens_a_shared_module_that_sits_in_a_copied_one_inside_a_boundary() {
    let reg = registry();
    let (ir, top, _) = boundary_design();
    let mut c = ctx_of(&reg, &shared(0), (ir, top));
    steps(&reg, &mut c, &["lower", "map"]);
    assert!(live_modules(&c) > 1);
    let out = call(&reg, &mut c, "expand", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    assert!(out["scopes"].as_u64().unwrap() > 0, "{out}");
    assert_eq!(live_modules(&c), 1);
    let names = cell_names(&c);
    assert!(
        names.iter().any(|n| n.starts_with("o1/gen_mux.wr/m1/")),
        "{names:?}"
    );
    assert!(
        names.iter().any(|n| n.starts_with("o2/gen_mux.wr/m2/")),
        "{names:?}"
    );
    report_summary(&reg, &mut c).unwrap();
}

#[test]
fn flat_only_is_an_unknown_parameter() {
    let reg = registry();
    let mut c = ctx(&reg, &[]);
    lower(&reg, &mut c).unwrap();
    let e = call(&reg, &mut c, "dce", json!({"flat_only": true})).unwrap_err();
    assert_eq!(e.code().as_str(), "API0001", "{}", e.message);
    assert!(e.message.contains("flat_only"), "{}", e.message);
}

// ---- the regions of the copy ----

/// `leaf(a, b) = a + b + a` on three bits (a counter tree and its final adder, two regions with
/// records) and `top` with `u0` and `u1` of it. With `tie`, `u1` has both operands tied to 0.
/// With `clash`, `top` also has a register named `u0/q` where the leaf has `q` (the flat names
/// collide after the regions of the copy were made).
#[allow(
    clippy::too_many_lines,
    reason = "one Word IR fixture: the leaf, the top and the two switches"
)]
fn mul_pair(tie: bool, clash: bool) -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let a = input(&mut ir, leaf, "a", 3);
    let b = input(&mut ir, leaf, "b", 3);
    let clk = input(&mut ir, leaf, "clk", 1);
    // The op is tagged with the region 0 of the design (`marked_ctx`), a plain adder region that
    // holds the regions of the lowering.
    let op = ir
        .add_op(
            leaf,
            OpSpec::Nary {
                kind: OpKind::Add,
                args: &[a, b, a],
            },
            Some(sc_core::id::DpRegionId::new(0)),
            None,
        )
        .unwrap();
    let y = ValueId::new(ir.op_results(op).start);
    ir.add_op(
        leaf,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    if clash {
        let q = ir
            .add_op(
                leaf,
                OpSpec::Reg {
                    name: "q[2:0]",
                    clk,
                    d: a,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        let q = ValueId::new(ir.op_results(q).start);
        ir.add_op(
            leaf,
            OpSpec::Output {
                name: "z",
                value: q,
            },
            None,
            None,
        )
        .unwrap();
    }
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 3);
    let b = input(&mut ir, top, "b", 3);
    let clk = input(&mut ir, top, "clk", 1);
    let zero = constant(&mut ir, top, 3, 0);
    let mut outs = Vec::new();
    for (k, tied) in [false, tie].into_iter().enumerate() {
        let args: Vec<ValueId> = if tied {
            vec![zero, zero, clk]
        } else {
            vec![a, b, clk]
        };
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: leaf,
                    name: &name,
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        outs.push(ValueId::new(ir.op_results(u).start));
        if clash {
            outs.push(ValueId::new(ir.op_results(u).start + 1));
        }
    }
    for (k, v) in outs.into_iter().enumerate() {
        let name = format!("o{k}");
        ir.add_op(
            top,
            OpSpec::Output {
                name: &name,
                value: v,
            },
            None,
            None,
        )
        .unwrap();
    }
    if clash {
        let r = ir
            .add_op(
                top,
                OpSpec::Reg {
                    name: "u0/q[2:0]",
                    clk,
                    d: a,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        let r = ValueId::new(ir.op_results(r).start);
        ir.add_op(
            top,
            OpSpec::Output {
                name: "r",
                value: r,
            },
            None,
            None,
        )
        .unwrap();
    }
    (ir, top)
}

/// `ctx_of` with the region 0 that `mul_pair` tags its adder with, made before the Word IR.
fn marked_ctx(reg: &Registry, (word, top): (WordIr, WModuleId)) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // The tests run the self-checks (`run.self_check` is off by default).
    knobs.insert("run.self_check".into(), sc_api::knob::KnobValue::Bool(true));
    c.env.knobs = knobs;
    let mut t = c.db.begin();
    t.set_libs(crate::synth_lower::sky130().clone()).unwrap();
    // The region of the op: no record, as the frontend makes it.
    t.add_dp_region("mul");
    crate::synth_lower::link_sets(&mut t, &word, crate::synth_lower::SETS);
    t.set_extension(Arc::new(word.golden())).unwrap();
    t.set_extension(Arc::new(word)).unwrap();
    t.set_extension(Arc::new(Tops::new(&[top.raw()]))).unwrap();
    let _ = t.commit("setup");
    c
}

/// The name of each region of the design from the ID `from` on.
fn region_names(c: &Ctx, from: u32) -> Vec<String> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    (from..d.dp_regions.len())
        .map(|r| c.db.name(*d.dp_regions.name.get(r)).to_owned())
        .collect()
}

/// One region for each tag of each occurrence, named by the path and the old name, in the
/// order of the occurrences.
#[test]
fn the_copy_makes_one_region_for_each_occurrence_and_tag() {
    let reg = registry();
    let mut c = marked_ctx(&reg, mul_pair(false, false));
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["regions"], 4, "{out}");
    // The region 0 is the tag of the op, the region 1 the sum region of the tree and the region 2
    // its final adder; the copies follow. No gate carries the tag of the op, so it has no copy.
    assert_eq!(
        region_names(&c, 3),
        [
            "u0/leaf.sum0",
            "u0/leaf.add0",
            "u1/leaf.sum0",
            "u1/leaf.add0"
        ]
    );
}

/// The record of a region goes to each copy with its parent in the same occurrence, and the
/// addends go with it.
#[test]
fn the_copies_of_a_region_have_their_parent_in_their_occurrence_and_the_addends() {
    use sc_core::id::DpRegionId;
    let reg = registry();
    let mut c = marked_ctx(&reg, mul_pair(false, false));
    lower(&reg, &mut c).unwrap();
    let snap = c.db.snapshot();
    let d = &snap.design;
    let id = DpRegionId::new;
    let sum = d.dp_regions.record(id(1)).unwrap();
    let original = d.dp_regions.record(id(2)).unwrap();
    assert_eq!(sum.kind, sc_db::ArithKind::Sum);
    assert_eq!(sum.parent, Some(id(0)));
    assert_eq!(original.parent, Some(id(1)));
    assert_eq!(d.dp_regions.addends(id(1)).len(), 3);
    assert_eq!(d.dp_regions.addends(id(2)).len(), 0);
    // u0: the sum region is the region 3, its adder the region 4; u1: 5 and 6. The adder of a
    // copy has the sum region of the same copy as its parent, and the sum region has no parent
    // (the region of the op has no gate in the flat module, so it has no copy).
    for (tree, adder) in [(3, 4), (5, 6)] {
        let rec = d.dp_regions.record(id(adder)).unwrap();
        assert_eq!(rec.parent, Some(id(tree)), "adder {adder}");
        assert_eq!((rec.kind, rec.width), (original.kind, original.width));
        let srec = d.dp_regions.record(id(tree)).unwrap();
        assert_eq!((srec.kind, srec.parent), (sc_db::ArithKind::Sum, None));
        assert_eq!(
            d.dp_regions.addends(id(tree)),
            d.dp_regions.addends(id(1)),
            "sum region {tree}"
        );
        assert_eq!(d.dp_regions.addends(id(adder)).len(), 0, "adder {adder}");
    }
}

/// The flat module holds the ports of each copy of the adder, and the nodes of a copy carry
/// the tag of that copy.
#[test]
fn the_flat_module_has_the_arith_ports_of_each_copy() {
    use sc_core::id::DpRegionId;
    use sc_db::Role;
    let reg = registry();
    let mut c = marked_ctx(&reg, mul_pair(false, false));
    lower(&reg, &mut c).unwrap();
    let ir = bit(&c);
    let m = ir.modules()[0];
    let found: Vec<_> = ir.arith_regions().collect();
    assert_eq!(found.len(), 4);
    for ((rm, r, ports), want) in found.into_iter().zip([3, 4, 5, 6]) {
        assert_eq!((rm, r), (m, DpRegionId::new(want)));
        assert_ne!(ports.len(), 0);
        let sum = ports.iter().find(|p| p.0 == Role::Sum(0)).unwrap().1;
        // The sum bit is a gate of the final adder, whose region is the second of each copy.
        if want % 2 == 0 {
            assert_eq!(ir.node_dp_region(sum.node()), Some(r));
        }
        assert!(ports.iter().all(|(_, l)| ir.is_alive(l.node())));
    }
}

/// The tag of the op carries no gate of the tree (the sum region and the adder do), so the
/// flat module has no copy of it and nothing is dissolved.
#[test]
fn the_region_of_the_op_has_no_copy_and_nothing_is_dissolved() {
    let reg = registry();
    let mut c = marked_ctx(&reg, mul_pair(false, false));
    lower(&reg, &mut c).unwrap();
    let snap = c.db.snapshot();
    let d = &snap.design;
    assert_eq!(d.dp_regions.len(), 7);
    for r in 3..7 {
        assert!(
            d.dp_regions.is_alive(sc_core::id::DpRegionId::new(r)),
            "{r}"
        );
    }
    assert_eq!(notes(&mut c, "DB0016").len(), 0);
}

/// A leaf with one `and` whose op carries the region 0, instantiated twice: its gates carry the tag
/// 0 and the region 0 has a record (a sum region, set up by `record_ctx`) but no boundary signal.
fn and_pair() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let a = input(&mut ir, leaf, "a", 3);
    let b = input(&mut ir, leaf, "b", 3);
    let op = ir
        .add_op(
            leaf,
            OpSpec::Nary {
                kind: OpKind::And,
                args: &[a, b],
            },
            Some(sc_core::id::DpRegionId::new(0)),
            None,
        )
        .unwrap();
    let y = ValueId::new(ir.op_results(op).start);
    ir.add_op(
        leaf,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 3);
    let b = input(&mut ir, top, "b", 3);
    for k in 0..2 {
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: leaf,
                    name: &name,
                    args: &[a, b],
                },
                None,
                None,
            )
            .unwrap();
        let v = ValueId::new(ir.op_results(u).start);
        ir.add_op(
            top,
            OpSpec::Output {
                name: &format!("o{k}"),
                value: v,
            },
            None,
            None,
        )
        .unwrap();
    }
    (ir, top)
}

/// A copy of a region that has a record and no boundary signal in the flat module (here a sum
/// region that tags plain logic) is dissolved with its note, never kept half: the two copies of
/// the region 0 end, the original stays, and each note names its copy.
/// Mutation: the dissolve loop at the end of `finish_inline` removed leaves both copies alive.
#[test]
fn a_sum_region_copy_that_lost_its_ports_is_dissolved_with_its_note() {
    use sc_core::id::DpRegionId;
    let reg = registry();
    let (word, top) = and_pair();
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    knobs.insert("run.self_check".into(), sc_api::knob::KnobValue::Bool(true));
    c.env.knobs = knobs;
    let mut t = c.db.begin();
    t.set_libs(crate::synth_lower::sky130().clone()).unwrap();
    t.add_dp_region_with(
        "mul",
        sc_db::ArithRecord {
            kind: sc_db::ArithKind::Sum,
            width: 3,
            parent: None,
            arch: 0,
        },
    );
    crate::synth_lower::link_sets(&mut t, &word, crate::synth_lower::SETS);
    t.set_extension(Arc::new(word.golden())).unwrap();
    t.set_extension(Arc::new(word)).unwrap();
    t.set_extension(Arc::new(Tops::new(&[top.raw()]))).unwrap();
    let _ = t.commit("setup");
    lower(&reg, &mut c).unwrap();
    let snap = c.db.snapshot();
    let d = &snap.design;
    assert_eq!(region_names(&c, 1), ["u0/mul", "u1/mul"]);
    assert!(d.dp_regions.is_alive(DpRegionId::new(0)));
    for r in [1, 2] {
        let id = DpRegionId::new(r);
        assert!(!d.dp_regions.is_alive(id), "region {r}");
        assert!(d.dp_regions.record(id).is_none(), "region {r}");
    }
    let note = notes(&mut c, "DB0016");
    assert_eq!(note.len(), 2, "{note:?}");
    assert!(note[0].contains("u0/mul"), "{}", note[0]);
    assert!(note[1].contains("u1/mul"), "{}", note[1]);
    // The stored Bit IR has no row tagged with a dissolved region: the dissolve ran after it was set.
    let bit = d.ext::<BitIr>(&BIT).unwrap();
    let report = sc_bit::verify_with(bit, &d.dp_regions, d.libs.as_deref());
    let errors: Vec<_> = report
        .diags
        .iter()
        .filter(|x| x.severity() == sc_api::diag::Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    assert!(note[0].contains("bit"), "{}", note[0]);
}

/// A refusal found after the regions of the copy were made (two registers with one flat name)
/// leaves the epoch and the regions as they were.
#[test]
fn a_refusal_after_the_regions_were_made_leaves_the_design_as_it_was() {
    let reg = registry();
    let mut c = marked_ctx(&reg, mul_pair(false, true));
    let before = c.db.snapshot();
    let regions = before.design.dp_regions.len();
    let e = lower(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1007", "{}", e.message);
    let after = c.db.snapshot();
    assert_eq!(after.epoch, before.epoch);
    assert_eq!(after.design.dp_regions.len(), regions);
    assert!(after.design.ext::<BitIr>(&BIT).is_none());
}

/// No single top is `SYN1002` at the stage `lower`, with the count of tops, and the design is as
/// it was.
#[test]
fn zero_or_several_tops_are_refused_by_lower() {
    let reg = registry();
    for (tops, want) in [(&[][..], 0), (&[0, 2][..], 2)] {
        let mut c = ctx(&reg, &[]);
        let mut t = c.db.begin();
        t.set_extension(Arc::new(Tops::new(tops))).unwrap();
        let _ = t.commit("tops");
        let epoch = c.db.snapshot().epoch;
        let e = lower(&reg, &mut c).unwrap_err();
        assert_eq!(e.code().as_str(), "SYN1002", "{}", e.message);
        assert!(
            e.message.contains(&format!("{want} top modules")) && e.message.contains("elaborate"),
            "{}",
            e.message
        );
        assert_eq!(c.db.snapshot().epoch, epoch);
        assert!(c.db.snapshot().design.ext::<BitIr>(&BIT).is_none());
    }
}

/// Reads the SDC `text` into the design of `c`.
fn read_sdc(reg: &Registry, c: &mut Ctx, text: &str) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("d.sdc");
    std::fs::write(&file, text).unwrap();
    call(reg, c, "io.read_sdc", json!({"files": [file]})).unwrap();
}

const KEPT_PIN_SDC: &str = "create_clock -name clk -period 10 [get_ports clk]\n\
     create_generated_clock -name g -source [get_ports clk] -divide_by 1 [get_pins u0/y]\n";

/// A pin query whose names cannot be listed before the netlist exists is a note that counts
/// them: the flat copy keeps no pin for it.
#[test]
fn pin_queries_that_cannot_be_bounded_are_counted_in_a_note() {
    let reg = registry();
    let mut c = ctx_of(&reg, &[], reg_design());
    read_sdc(
        &reg,
        &mut c,
        "create_clock -name clk -period 10 [get_ports clk]\n\
         set_false_path -through [get_pins -regexp {u0/.*}]\n\
         set_false_path -through [get_pins -hierarchical -filter {name == y}]\n",
    );
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["pins_kept"], 0, "{out}");
    assert_eq!(
        notes(&mut c, "SYN1017"),
        [
            "2 pin queries of the constraints have a shape (-regexp, -filter, -of_objects) that cannot name a pin of a dissolved scope"
        ]
    );
}

/// Under `hier.mode = shared` a pin of a scope that the copy dissolves gets its buffer as it does
/// under flat, and `synth.check` passes.
#[test]
fn a_named_pin_with_the_shared_mode_gets_a_buffer() {
    let reg = registry();
    // Nothing is shared at this threshold, so the scope of `u0` is dissolved.
    let mut c = ctx_of(&reg, &shared(1_000_000), reg_design());
    read_sdc(&reg, &mut c, KEPT_PIN_SDC);
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["pins_kept"], 1, "{out}");
    steps(&reg, &mut c, &["map"]);
    let names = cell_names(&c);
    assert!(names.iter().any(|n| n == "u0/y$pin"), "{names:?}");
    assert!(
        !names.iter().any(|n| n.starts_with("u1/y$pin")),
        "{names:?}"
    );
    let checked = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(checked["outputs_different"], 0, "{checked}");
    // A boundary stays an instance in the shared copy, so its pin is in the netlist: no buffer.
    let mut c = ctx_of(&reg, &shared(0), reg_design());
    read_sdc(&reg, &mut c, KEPT_PIN_SDC);
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["pins_kept"], 0, "{out}");
}

/// `small(a, b) = a + b` (two bits); `pp(a, b)` holds one `small` (`g`) and a few gates of its own;
/// `top` holds two `pp` (`k1`, `k2`).
fn kept_with_child() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let small = ir.add_module("small").unwrap();
    let a = input(&mut ir, small, "a", 2);
    let b = input(&mut ir, small, "b", 2);
    let y = nary(&mut ir, small, OpKind::Add, &[a, b]);
    ir.add_op(
        small,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    let pp = ir.add_module("pp").unwrap();
    let a = input(&mut ir, pp, "a", 2);
    let b = input(&mut ir, pp, "b", 2);
    let u = ir
        .add_op(
            pp,
            OpSpec::Inst {
                callee: small,
                name: "g",
                args: &[a, b],
            },
            None,
            None,
        )
        .unwrap();
    let x = ValueId::new(ir.op_results(u).start);
    let p = nary(&mut ir, pp, OpKind::Xor, &[x, a]);
    let q = nary(&mut ir, pp, OpKind::Xor, &[x, b]);
    let r = nary(&mut ir, pp, OpKind::And, &[p, q]);
    let y = nary(&mut ir, pp, OpKind::Xor, &[r, p]);
    ir.add_op(
        pp,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    let mut outs = Vec::new();
    for (name, args) in [("k1", [a, b]), ("k2", [b, a])] {
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: pp,
                    name,
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        outs.push(ValueId::new(ir.op_results(u).start));
    }
    for (name, v) in ["y1", "y2"].into_iter().zip(outs) {
        ir.add_op(top, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    (ir, top)
}

/// The pin `k1/g/y[1]` names a scope that the copy of the shared content `pp` dissolves; `pp`
/// stays one content that two instances use. The buffer is in that content, so both occurrences
/// have it (a bit named at one occurrence is a bit of the module). The check passes, and the
/// stage `expand` gives one row of the record and one cell for each occurrence.
#[test]
fn a_pin_of_a_scope_dissolved_inside_a_kept_content_is_buffered_at_every_occurrence() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(10), kept_with_child());
    read_sdc(
        &reg,
        &mut c,
        "create_clock -name v -period 10\n\
         set_false_path -through [get_pins {k1/g/y[1]}]\n",
    );
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["pins_kept"], 2, "{out}");
    steps(&reg, &mut c, &["map"]);
    let checked = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(checked["outputs_different"], 0, "{checked}");
    assert_eq!(live_modules(&c), 2, "the top and the shared content");
    steps(&reg, &mut c, &["expand"]);
    assert_eq!(live_modules(&c), 1);
    let snap = c.db.snapshot();
    let d = &snap.design;
    let rec = d.ext::<sc_db::HierRecord>(&sc_db::HIER).unwrap();
    let mut rows: Vec<(String, String)> = rec
        .buffers()
        .iter()
        .map(|b| {
            (
                sc_db::hierarchy::scope_path(d, b.inst).unwrap().to_owned(),
                rec.str(b.cell).to_owned(),
            )
        })
        .collect();
    rows.sort();
    let want = [("k1/g", "k1/g/y[1]$pin"), ("k2/g", "k2/g/y[1]$pin")]
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .to_vec();
    assert_eq!(rows, want);
    let cells = cell_names(&c);
    for (_, cell) in &want {
        assert!(cells.contains(cell), "{cell} in {cells:?}");
    }
}

/// `small(a, b) = a + b` (two bits); `pp(a, b)` has `y` straight from its `small` (`g`) and `z`
/// from gates of its own; `top` holds two `pp`, `k1` and `k2`: every path to `y1` runs through
/// `k1/g/y`, every path to `y2` through `k2/g/y`.
fn through_pin_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let small = ir.add_module("small").unwrap();
    let a = input(&mut ir, small, "a", 2);
    let b = input(&mut ir, small, "b", 2);
    let y = nary(&mut ir, small, OpKind::Add, &[a, b]);
    ir.add_op(
        small,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    let pp = ir.add_module("pp").unwrap();
    let a = input(&mut ir, pp, "a", 2);
    let b = input(&mut ir, pp, "b", 2);
    let u = ir
        .add_op(
            pp,
            OpSpec::Inst {
                callee: small,
                name: "g",
                args: &[a, b],
            },
            None,
            None,
        )
        .unwrap();
    let x = ValueId::new(ir.op_results(u).start);
    let p = nary(&mut ir, pp, OpKind::Xor, &[a, b]);
    let q = nary(&mut ir, pp, OpKind::And, &[p, a]);
    let z = nary(&mut ir, pp, OpKind::Xor, &[q, b]);
    for (name, value) in [("y", x), ("z", z)] {
        ir.add_op(pp, OpSpec::Output { name, value }, None, None)
            .unwrap();
    }
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    let mut outs = Vec::new();
    for (name, args) in [("k1", [a, b]), ("k2", [b, a])] {
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: pp,
                    name,
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        outs.push((
            ValueId::new(ir.op_results(u).start),
            ValueId::new(ir.op_results(u).start + 1),
        ));
    }
    for (k, (y, z)) in outs.into_iter().enumerate() {
        for (name, value) in [(format!("y{}", k + 1), y), (format!("z{}", k + 1), z)] {
            ir.add_op(top, OpSpec::Output { name: &name, value }, None, None)
                .unwrap();
        }
    }
    (ir, top)
}

/// The constraints of `through_pin_design` with one more line.
fn through_pin_sdc(line: &str) -> String {
    format!(
        "create_clock -name v -period 10\n\
         set_input_delay 1 -clock v [get_ports {{a* b*}}]\n\
         set_output_delay 1 -clock v [get_ports {{y1* y2* z1* z2*}}]\n\
         set_load 1 [get_ports {{y1* y2* z1* z2*}}]\n{line}\n"
    )
}

/// The timed counts of `through_pin_design` after the stages `build` runs, for the false path
/// `fp` ("" for none).
fn through_pin_timed(
    reg: &Registry,
    set: &[(&str, KnobValue)],
    block: bool,
    build: &[&str],
    fp: &str,
) -> [u64; 3] {
    let mut c = ctx_of(reg, set, through_pin_design());
    if block {
        call(reg, &mut c, "design.block", json!({"module": "pp"})).unwrap();
    }
    read_sdc(reg, &mut c, &through_pin_sdc(fp));
    // The stage `datapath` reads the constraints with the timer: the pin resolves there.
    steps(reg, &mut c, &["lower", "dce", "datapath", "map"]);
    steps(reg, &mut c, build);
    timed(&report_summary(reg, &mut c).unwrap())
}

/// The false path through `k1/g/y[1]` cuts the paths to `y1` and no path to `y2`: a pin that
/// the timer mapped to the buffer of the other instance would cut the other endpoint.
fn assert_pin_of_k1(reg: &Registry, set: &[(&str, KnobValue)], block: bool, build: &[&str]) {
    let at = |fp: &str| through_pin_timed(reg, set, block, build, fp);
    let free = at("");
    let to_y1 = at("set_false_path -through [get_pins {k1/g/y[1]}] -to [get_ports {y1*}]");
    let to_y2 = at("set_false_path -through [get_pins {k1/g/y[1]}] -to [get_ports {y2*}]");
    assert_eq!(to_y2, free, "a path to y2 does not run through k1");
    assert_eq!(to_y1[0], free[0], "{to_y1:?} {free:?}");
    assert_eq!(to_y1[1], free[1] - 1, "{to_y1:?} {free:?}");
    assert_eq!(to_y1[2], free[2] - 1, "{to_y1:?} {free:?}");
}

/// A block `pp` under the flat default: the copy of `pp` dissolves `g`, and the pin `k1/g/y[1]`
/// that a constraint names gets its buffer (#1835). The timer resolves it for the stage
/// `datapath` and on the two uses of the block after the stage `uniquify`.
#[test]
fn a_pin_inside_a_block_is_resolved_by_the_timer_under_flat() {
    let reg = registry();
    assert_pin_of_k1(&reg, &[], true, &["uniquify"]);
}

/// The pin of a scope that a shared content dissolves is resolved by the timer after the stage
/// `expand` and on a uniquified hierarchy (a module that two instances use is refused before,
/// `DB0225`), for the instance that the constraint names and for no other.
#[test]
fn a_pin_inside_a_shared_content_is_resolved_by_the_timer_at_every_stage() {
    let reg = registry();
    let set = shared(10);
    assert_pin_of_k1(&reg, &set, false, &["expand"]);
    assert_pin_of_k1(&reg, &set, false, &["uniquify"]);
    assert_pin_of_k1(&reg, &set, false, &["uniquify", "expand"]);
}

/// `synth.check` reads the buffer of a kept pin as a buffer: the golden side has no such cell,
/// and the netlist is still proved equal. A netlist whose buffer is an inverter is different.
#[test]
fn the_check_reads_the_buffer_of_a_kept_pin_as_a_buffer() {
    use sc_core::id::{InstId, LibCellId};
    use sc_core::names::NameLookup;
    let reg = registry();
    let mut c = ctx_of(&reg, &[], reg_design());
    read_sdc(&reg, &mut c, KEPT_PIN_SDC);
    steps(&reg, &mut c, &["lower", "map"]);
    assert!(cell_names(&c).iter().any(|n| n == "u0/y$pin"));
    let out = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(out["outputs_different"], 0, "{out}");
    // The buffer becomes an inverter of the same name on the same nets.
    let mut t = c.db.begin();
    let d = t.design();
    let inv = (0..d.libs.as_deref().unwrap().cell_count())
        .map(LibCellId::new)
        .find(|&l| d.libs.as_deref().unwrap().master(l).name == "sky130_fd_sc_hd__inv_1")
        .expect("the library has inv_1");
    let buf = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .find(|&i| d.inst_name(i) == "u0/y$pin")
        .unwrap();
    let parent = *d.insts.parent.get(buf);
    let net_of = |port: &str| {
        d.pins_of(InstId::new(buf))
            .into_iter()
            .find(|p| d.name(*d.pins.port.get(p.raw())) == port)
            .map(|p| d.pins.net.get(p.raw()).unwrap())
            .unwrap()
    };
    let (input, output) = (net_of("A"), net_of("X"));
    let (scope, local) = (*d.insts.scope.get(buf), d.inst_local(buf).to_owned());
    t.delete_inst(InstId::new(buf)).unwrap();
    let g = t
        .add_inst(scope, &local, parent, sc_db::MasterRef::LibCell(inv))
        .unwrap();
    let a = t.add_pin(g, "A").unwrap();
    let y = t.add_pin(g, "Y").unwrap();
    t.connect(a, Some(input)).unwrap();
    t.connect(y, Some(output)).unwrap();
    let _ = t.commit("swap the buffer for an inverter");
    let e = call(&reg, &mut c, "synth.check", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "CHK0001", "{}", e.message);
}

// ---- the pin rows of the record and the resolver (#1840) ----

/// The constraints of the three-state case: a false path through the output pin of `u0`.
const PIN_STATES_SDC: &str = "create_clock -name clk -period 10 [get_ports clk]\n\
     set_input_delay 1 -clock clk [get_ports a]\n\
     set_output_delay 1 -clock clk [get_ports {y0 y1}]\n\
     set_load 1 [get_ports {y0 y1}]\n\
     set_false_path -through [get_pins u0/y]\n";

/// `timing.report` with the summary, and its result.
fn report_summary(reg: &Registry, c: &mut Ctx) -> Result<Value, Diagnostic> {
    let dir = tempfile::tempdir().unwrap();
    call(
        reg,
        c,
        "timing.report",
        json!({
            "out_dir": dir.path().display().to_string(),
            "paths": 0, "paths_per_endpoint": 1, "digits": 3, "fanout": false, "cap": false,
            "nets": false, "summary": true, "paths_txt": false, "paths_json": false,
            "points": false, "endpoint_slacks": "none", "slack_bins": [0.0],
        }),
    )
}

/// The counts of the timed endpoints of a report: what a false path through a pin changes.
fn timed(v: &Value) -> [u64; 3] {
    ["endpoints", "timed_setup", "timed_hold"].map(|k| v[k].as_u64().unwrap())
}

/// One SDC file, a false path through the output pin of `u0`, gives the same timed endpoints in
/// the three states of the hierarchy: a hierarchy that stays (the pin is a pin of an instance), a
/// flattened one with its record, and a dissolved one that keeps the pin as a boundary buffer.
/// The endpoint behind the pin is untimed in each, and the other two stay timed.
#[test]
fn one_sdc_file_gives_the_same_timed_endpoints_in_the_three_states() {
    let reg = registry();
    // The constraints are read before `lower`, so the dissolved state can keep its pin.
    let state = |set: &[(&str, KnobValue)], more: &[&str], pin_sdc: &str| {
        let mut c = ctx_of(&reg, set, reg_design());
        read_sdc(&reg, &mut c, pin_sdc);
        steps(&reg, &mut c, &["lower", "map"]);
        steps(&reg, &mut c, more);
        timed(&report_summary(&reg, &mut c).unwrap())
    };
    let dissolved = state(&[], &[], PIN_STATES_SDC);
    let flattened = state(&shared(0), &["uniquify", "design.flatten"], PIN_STATES_SDC);
    let hierarchical = state(&shared(0), &["uniquify"], PIN_STATES_SDC);
    assert_eq!(dissolved, hierarchical, "dissolved against hierarchical");
    assert_eq!(flattened, hierarchical, "flattened against hierarchical");
    // The false path changes the result: without it the endpoint is timed.
    let free = state(
        &[],
        &[],
        &PIN_STATES_SDC.replace("set_false_path", "# set_false_path"),
    );
    assert_eq!(free[0], dissolved[0]);
    assert_eq!(free[1], dissolved[1] + 1, "{free:?} {dissolved:?}");
}

/// `dadd` adds its two inputs (`y = a + b`, four bits); `top` feeds `u0` its inputs `a` and `b` and
/// outputs the sum: the boundary pin `u0/y[0]` is on the output of an adder region.
fn adder_pass_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("dadd").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let b = input(&mut ir, m, "b", 4);
    let y = nary(&mut ir, m, OpKind::Add, &[a, b]);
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
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 4);
    let b = input(&mut ir, top, "b", 4);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: m,
                name: "u0",
                args: &[a, b],
            },
            None,
            None,
        )
        .unwrap();
    let y = ValueId::new(ir.op_results(u).start);
    ir.add_op(
        top,
        OpSpec::Output {
            name: "s",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    (ir, top)
}

/// The trial map of the stage `datapath` writes the rows of the boundary buffers as the stage
/// `map` does: the timer that times the trial resolves a constraint on the pin `u0/y[0]` of the
/// dissolved scope (without the row it is `TIM0241` and the step fails), and the netlist that
/// the stage `map` writes afterwards has the row.
#[test]
fn the_datapath_trial_map_has_the_rows_of_the_boundary_buffers() {
    let reg = registry();
    let mut c = ctx_of(&reg, &[], adder_pass_design());
    read_sdc(
        &reg,
        &mut c,
        "create_clock -name v -period 4000\n\
         set_input_delay 0 -clock v [get_ports {a* b*}]\n\
         set_output_delay 0 -clock v [get_ports s*]\n\
         set_max_delay 3500 -through [get_pins {u0/y[0]}]\n",
    );
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["pins_kept"], 1, "{out}");
    let dp = call(&reg, &mut c, "datapath", json!({}))
        .unwrap_or_else(|e| panic!("datapath: {} {}", e.code().as_str(), e.message));
    assert!(
        dp["regions"].as_u64().unwrap_or(0) > 0 || dp["adders"].as_u64().unwrap_or(0) > 0,
        "the step has an adder to try: {dp}"
    );
    steps(&reg, &mut c, &["map"]);
    let snap = c.db.snapshot();
    let rec = snap.design.ext::<sc_db::HierRecord>(&sc_db::HIER).unwrap();
    assert_eq!(rec.buffers().len(), 1, "{:?}", rec.buffers());
    assert_eq!(rec.buffers()[0].bit, Some(0));
}

/// `rconst` has the flop `q` on `a` and the output `y`, tied to 1; `top` has one instance `u0`
/// and drives `y0` from it. `u0/y` is a pin that a constant drives.
fn const_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("rconst").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let a = input(&mut ir, m, "a", 1);
    let q = reg_of(&mut ir, m, clk, a);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "q",
            value: q,
        },
        None,
        None,
    )
    .unwrap();
    let one = constant(&mut ir, m, 1, 1);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: one,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let a = input(&mut ir, top, "a", 1);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: m,
                name: "u0",
                args: &[clk, a],
            },
            None,
            None,
        )
        .unwrap();
    for (k, name) in ["q0", "y0"].into_iter().enumerate() {
        let v = ValueId::new(ir.op_results(u).start + u32::try_from(k).unwrap());
        ir.add_op(top, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    (ir, top)
}

/// A kept pin that a constant drives: the constraint on it is dropped with its own warning and
/// the report goes on; the pin of the same instance that a signal drives is not dropped.
#[test]
fn a_kept_pin_driven_by_a_constant_is_a_warning_and_its_constraint_is_dropped() {
    let reg = registry();
    let mut c = ctx_of(&reg, &[], const_design());
    read_sdc(
        &reg,
        &mut c,
        "create_clock -name clk -period 10 [get_ports clk]\n\
         set_input_delay 1 -clock clk [get_ports a]\n\
         set_output_delay 1 -clock clk [get_ports {q0 y0}]\n\
         set_false_path -through [get_pins u0/y]\n\
         set_false_path -through [get_pins u0/q]\n",
    );
    steps(&reg, &mut c, &["lower", "map"]);
    let snap = c.db.snapshot();
    let rec = snap.design.ext::<sc_db::HierRecord>(&sc_db::HIER).unwrap();
    assert_eq!(rec.buffers().len(), 2, "both pins are kept");
    drop(snap);
    let _ = notes(&mut c, "TIM0242");
    report_summary(&reg, &mut c).unwrap();
    let w = notes(&mut c, "TIM0242");
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(
        w[0].contains("u0/y$pin") && w[0].contains("driven by a constant"),
        "{}",
        w[0]
    );
}

/// `cpass` passes its clock through (`y` is `clk`); `top` feeds `u0` the clock and clocks four
/// registers from its output: the boundary pin `u0/y` is on the clock path.
fn clock_pass_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("cpass").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: clk,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let a = input(&mut ir, top, "a", 1);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: m,
                name: "u0",
                args: &[clk],
            },
            None,
            None,
        )
        .unwrap();
    let gclk = ValueId::new(ir.op_results(u).start);
    for k in 0..4 {
        let q = ir
            .add_op(
                top,
                OpSpec::Reg {
                    name: &format!("q{k}"),
                    clk: gclk,
                    d: a,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        let q = ValueId::new(ir.op_results(q).start);
        ir.add_op(
            top,
            OpSpec::Output {
                name: &format!("o{k}"),
                value: q,
            },
            None,
            None,
        )
        .unwrap();
    }
    (ir, top)
}

const CLOCK_PASS_SDC: &str = "create_clock -name clk -period 10 [get_ports clk]\n\
     set_input_delay 1 -clock clk [get_ports a]\n\
     set_output_delay 1 -clock clk [get_ports {o0 o1 o2 o3}]\n\
     set_load 1 [get_ports {o0 o1 o2 o3}]\n\
     set_max_delay 9 -through [get_pins u0/y]\n";

/// The mapped design `design` with the constraints `sdc`, placed and legal, with the pin `u0/y`
/// kept.
fn placed_with(reg: &Registry, design: (WordIr, WModuleId), sdc: &str) -> Ctx {
    let mut c = ctx_of(reg, &[], design);
    read_sdc(reg, &mut c, sdc);
    steps(reg, &mut c, &["lower", "map"]);
    assert!(cell_names(&c).iter().any(|n| n == "u0/y$pin"));
    let run = |c: &mut Ctx, id: &str, p: Value| {
        call(reg, c, id, p).unwrap_or_else(|e| panic!("{id}: {} {}", e.code().as_str(), e.message))
    };
    run(
        &mut c,
        "floorplan.init",
        json!({
            "utilisation": 0.3, "aspect_ratio": 1.0, "core_margin_um": 2.0,
            "site": "unithd", "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
        }),
    );
    run(&mut c, "place.global", json!({"init": "center"}));
    run(&mut c, "place.legalize", json!({"scope": "all"}));
    c
}

/// The mapped design of [`clock_pass_design`], placed and legal, with the pin `u0/y` kept.
fn placed_clock_pass(reg: &Registry) -> Ctx {
    placed_with(reg, clock_pass_design(), CLOCK_PASS_SDC)
}

/// `dinv` inverts its input (`y = ~a`); `top` feeds `u0` the input `a` and four registers read its
/// output: the boundary pin `u0/y` is on a data path, behind an inverter.
fn data_pass_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("dinv").unwrap();
    let a = input(&mut ir, m, "a", 1);
    let n = nary(&mut ir, m, OpKind::Not, &[a]);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: n,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let a = input(&mut ir, top, "a", 1);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: m,
                name: "u0",
                args: &[a],
            },
            None,
            None,
        )
        .unwrap();
    let y = ValueId::new(ir.op_results(u).start);
    for k in 0..4 {
        let q = ir
            .add_op(
                top,
                OpSpec::Reg {
                    name: &format!("q{k}"),
                    clk,
                    d: y,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        let q = ValueId::new(ir.op_results(q).start);
        ir.add_op(
            top,
            OpSpec::Output {
                name: &format!("o{k}"),
                value: q,
            },
            None,
            None,
        )
        .unwrap();
    }
    (ir, top)
}

/// The path `a`, the inverter, the boundary buffer of `u0/y` and the registers breaks its setup
/// time and the slew limit, so every phase of `optimize` has work on it.
const DATA_PASS_SDC: &str = "create_clock -name clk -period 2 [get_ports clk]\n\
     set_input_delay 1.9 -clock clk [get_ports a]\n\
     set_output_delay 0.5 -clock clk [get_ports {o0 o1 o2 o3}]\n\
     set_load 0.5 [get_ports {o0 o1 o2 o3}]\n\
     set_max_delay 1.5 -through [get_pins u0/y]\n\
     set_max_transition 0.05 [current_design]\n";

/// Every live instance of the design with its master, by name.
fn all_shapes(c: &Ctx) -> Vec<(String, String)> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let mut v: Vec<(String, String)> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .filter_map(|i| match *d.insts.master.get(i) {
            sc_db::MasterRef::LibCell(l) => Some((
                d.inst_name(i).into_owned(),
                d.libs.as_deref().unwrap().master(l).name.clone(),
            )),
            sc_db::MasterRef::Module(_) => None,
        })
        .collect();
    v.sort();
    v
}

/// A master name and its pins with their nets.
type Shape = (String, Vec<(String, Option<u32>)>);

fn inst_shape(c: &Ctx, name: &str) -> Option<Shape> {
    use sc_core::names::NameLookup;
    let snap = c.db.snapshot();
    let d = &snap.design;
    let i = (0..d.insts.len()).find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == name)?;
    let sc_db::MasterRef::LibCell(l) = *d.insts.master.get(i) else {
        return None;
    };
    let mut pins: Vec<(String, Option<u32>)> = d
        .pins_of(sc_core::id::InstId::new(i))
        .into_iter()
        .map(|p| {
            (
                d.name(*d.pins.port.get(p.raw())).to_owned(),
                d.pins.net.get(p.raw()).map(sc_core::id::NetId::raw),
            )
        })
        .collect();
    pins.sort();
    Some((d.libs.as_deref().unwrap().master(l).name.clone(), pins))
}

/// The boundary buffer of a kept pin is left as it is by the removal of buffers and by every
/// phase of `optimize` (design rules, setup, hold, recovery), and the remap of the netlist reads
/// the keep mark, not the name. The path through it breaks its setup time and the slew limit, so
/// the phases have work: they change other cells of the design, never the buffer.
#[test]
fn the_buffer_of_a_kept_pin_is_left_alone_by_removal_remap_and_repair() {
    let reg = registry();
    let mut c = placed_with(&reg, data_pass_design(), DATA_PASS_SDC);
    let before = inst_shape(&c, "u0/y$pin").unwrap();
    let run = |c: &mut Ctx, id: &str, p: Value| {
        call(&reg, c, id, p).unwrap_or_else(|e| panic!("{id}: {} {}", e.code().as_str(), e.message))
    };
    {
        // The instance is marked keep, which every pass reads as `dont_touch`.
        let snap = c.db.snapshot();
        let d = &snap.design;
        let i = (0..d.insts.len())
            .find(|&i| d.inst_name(i) == "u0/y$pin")
            .unwrap();
        assert!(d.insts.keep_of(sc_core::id::InstId::new(i)));
    }
    run(&mut c, "remove_buffers", json!({}));
    assert_eq!(
        inst_shape(&c, "u0/y$pin"),
        Some(before.clone()),
        "remove_buffers"
    );
    // Every plain buffer, not only the ones a repair step put in.
    run(
        &mut c,
        "optimize",
        json!({"phases": ["unbuffer"], "unbuffer_scope": "all"}),
    );
    assert_eq!(
        inst_shape(&c, "u0/y$pin"),
        Some(before.clone()),
        "unbuffer all"
    );
    crate::synth_check::stage(&reg, &mut c, "remap", json!({})).unwrap();
    assert_eq!(inst_shape(&c, "u0/y$pin"), Some(before.clone()), "remap");
    let mapped = all_shapes(&c);
    for phase in [
        "unbuffer",
        "trees",
        "design_rules",
        "rebuffer",
        "setup",
        "hold",
        "recovery",
    ] {
        run(&mut c, "optimize", json!({"phases": [phase]}));
        assert_eq!(
            inst_shape(&c, "u0/y$pin"),
            Some(before.clone()),
            "optimize {phase}"
        );
    }
    // The phases had work: another cell of the path changed (the mark is what spared the buffer).
    assert_ne!(
        all_shapes(&c),
        mapped,
        "optimize changed nothing, the case does not test the mark"
    );
}

/// A boundary buffer on a clock: the clock tree build takes it as a gate of the tree. It ends the
/// tree of the port, its output roots a tree of its own with the four registers, it keeps its
/// cell and its name, and the build does not stop on the mark (`OPT0092`).
#[test]
fn a_boundary_buffer_on_a_clock_is_a_gate_of_the_clock_tree() {
    use sc_ctree::{ClockTreeRecord, Obj, Role};
    let reg = registry();
    let mut c = placed_clock_pass(&reg);
    c.env.knobs.insert(
        "cts.cells".into(),
        KnobValue::List(vec![
            "sky130_fd_sc_hd__clkbuf_4".into(),
            "sky130_fd_sc_hd__clkbuf_8".into(),
        ]),
    );
    c.env
        .knobs
        .insert("cts.max_slew_ps".into(), KnobValue::Float(400.0));
    let before = inst_shape(&c, "u0/y$pin").unwrap();
    let _ = c.env.events.take_sorted();
    call(&reg, &mut c, "cts.build", json!({}))
        .unwrap_or_else(|e| panic!("cts.build: {} {}", e.code().as_str(), e.message));
    let notes: Vec<String> = c
        .env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .filter(|d| d.code().as_str() == "CTS0032")
        .map(|d| d.message)
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("1 buffer marked keep stays on the clock trees as gates")
            && notes[0].contains("u0/y$pin/X"),
        "{}",
        notes[0]
    );
    // The buffer is the same cell driving the same net; the tree above drives its input through
    // a buffer of its own.
    let after = inst_shape(&c, "u0/y$pin").unwrap();
    assert_eq!(after.0, before.0);
    assert_eq!(after.1[1], before.1[1], "{after:?} {before:?}");
    let snap = c.db.snapshot();
    let d = &snap.design;
    let rec = ClockTreeRecord::of(d).unwrap();
    let name = |o: Obj| sc_ctree::netlist::obj_name(d, o);
    let roots: Vec<String> = rec.trees().iter().map(|t| name(t.root())).collect();
    assert_eq!(roots, ["u0/y$pin/X", "clk"], "{roots:?}");
    let below = &rec.trees()[0];
    let sinks = (0..below.len())
        .filter(|&i| below.role(i) == Role::Sink)
        .count();
    assert_eq!(sinks, 4);
    let top = &rec.trees()[1];
    let gates: Vec<String> = (0..top.len())
        .filter(|&i| top.role(i) == Role::Gate)
        .map(|i| name(top.obj(i)))
        .collect();
    assert_eq!(gates, ["u0/y$pin/A"]);
}

/// `leaf` (an `and`) used twice, and two equal parameter sets `leaf_1` and `leaf_2` of it (an
/// `or`), once each: the sets merge, `leaf` stays shared.
fn two_sets_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let l = leaf(&mut ir, "leaf");
    let or_leaf = |ir: &mut WordIr, name: &str| {
        let m = ir.add_module(name).unwrap();
        let a = input(ir, m, "a", 2);
        let b = input(ir, m, "b", 2);
        let _flush = input(ir, m, "flush", 1);
        let or = nary(ir, m, OpKind::Or, &[a, b]);
        ir.add_op(
            m,
            OpSpec::Output {
                name: "y",
                value: or,
            },
            None,
            None,
        )
        .unwrap();
        m
    };
    let s1 = or_leaf(&mut ir, "leaf_1");
    let s2 = or_leaf(&mut ir, "leaf_2");
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    let flush = input(&mut ir, top, "flush", 1);
    for (k, callee) in [l, l, s1, s2].into_iter().enumerate() {
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee,
                    name: &name,
                    args: &[a, b, flush],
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

/// The copies of the stage `uniquify` never take the name of a module of the Word IR or its
/// golden copy: the merged parameter set `leaf_2` is no module of the netlist any more, but the
/// sign-off pairs by name, so the second instance of `leaf` is not `leaf_2`.
#[test]
fn a_copy_never_takes_a_golden_name() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), two_sets_design());
    // No link names `leaf_1` and `leaf_2`: only the Word IR and its golden copy know them, so
    // the stage `uniquify` must read those names itself.
    let mut t = c.db.begin();
    let rec = t
        .design()
        .ext::<sc_db::HierRecord>(&sc_db::HIER)
        .cloned()
        .unwrap_or_default()
        .with_parameter_sets(&[]);
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("no links");
    steps(&reg, &mut c, &["lower", "map", "uniquify"]);
    let snap = c.db.snapshot();
    let d = &snap.design;
    let word: std::collections::BTreeSet<String> = d
        .ext::<WordIr>(&sc_word::WORD_GOLDEN)
        .unwrap()
        .modules()
        .into_iter()
        .map(|m| {
            d.ext::<WordIr>(&sc_word::WORD_GOLDEN)
                .unwrap()
                .module_name(m)
                .to_owned()
        })
        .collect();
    let rec = d.ext::<sc_db::HierRecord>(&sc_db::HIER).unwrap();
    let copies = rec.origins();
    assert!(!copies.is_empty(), "uniquify made no copy");
    for (copy, origin) in &copies {
        assert!(
            !word.contains(*copy),
            "the copy {copy} of {origin} has a golden name"
        );
    }
    call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
}

/// The name `leaf_2` is in the golden Word IR only: the working Word IR is swapped for another
/// one, the merged module is no module of the Bit IR or the netlist any more, and no link names
/// it. The stage `uniquify` must still not give it to a copy.
#[test]
fn a_copy_never_takes_a_name_that_only_the_golden_copy_has() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), two_sets_design());
    let mut t = c.db.begin();
    let rec = t
        .design()
        .ext::<sc_db::HierRecord>(&sc_db::HIER)
        .cloned()
        .unwrap_or_default()
        .with_parameter_sets(&[]);
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("no links");
    steps(&reg, &mut c, &["lower", "map"]);
    let mut other = WordIr::new();
    other.add_module("unrelated").unwrap();
    let mut t = c.db.begin();
    t.set_extension(Arc::new(other)).unwrap();
    let _ = t.commit("another working Word IR");
    {
        use sc_core::names::NameLookup as _;
        let snap = c.db.snapshot();
        let d = &snap.design;
        let names = |ir: &WordIr| -> Vec<String> {
            ir.modules()
                .into_iter()
                .map(|m| ir.module_name(m).to_owned())
                .collect()
        };
        assert!(
            names(d.ext::<WordIr>(&sc_word::WORD_GOLDEN).unwrap()).contains(&"leaf_2".to_owned())
        );
        assert!(!names(d.ext::<WordIr>(&sc_word::WORD).unwrap()).contains(&"leaf_2".to_owned()));
        let bit = d.ext::<BitIr>(&BIT).unwrap();
        assert!(
            bit.modules()
                .into_iter()
                .all(|m| bit.module_name(m) != "leaf_2")
        );
        assert!((0..d.modules.len()).all(|m| d.name(*d.modules.name.get(m)) != "leaf_2"));
    }
    steps(&reg, &mut c, &["uniquify"]);
    let snap = c.db.snapshot();
    let rec = snap.design.ext::<sc_db::HierRecord>(&sc_db::HIER).unwrap();
    let copies = rec.origins();
    assert!(!copies.is_empty(), "uniquify made no copy");
    for (copy, origin) in &copies {
        assert_ne!(
            *copy, "leaf_2",
            "the copy of {origin} has a name of the golden copy"
        );
        assert_ne!(
            *copy, "leaf_1",
            "the copy of {origin} has a name of the golden copy"
        );
    }
}

/// The number of live modules of the design.
fn live_modules(c: &Ctx) -> usize {
    let snap = c.db.snapshot();
    let d = &snap.design;
    (0..d.modules.len())
        .filter(|&m| *d.modules.alive.get(m))
        .count()
}

/// The stage `expand` turns the shared netlist into one flat module, with the instance paths of
/// the flat flow as names, and the timing reads it (#1549: no `DB0024` on the copied names).
#[test]
fn expand_makes_one_flat_module_that_timing_reads() {
    let reg = registry();
    let mut flat = ctx_of(&reg, &[], reg_design());
    steps(&reg, &mut flat, &["lower", "map", "expand"]);
    let mut c = ctx_of(&reg, &shared(0), reg_design());
    steps(&reg, &mut c, &["lower", "map"]);
    assert_eq!(live_modules(&c), 2, "the top and the shared module");
    let out = call(&reg, &mut c, "expand", json!({})).unwrap();
    assert_eq!(out["scopes"], 2, "{out}");
    assert_eq!(out["copies"], 0, "{out}");
    assert_eq!(live_modules(&c), 1);
    assert_eq!(cell_names(&flat), cell_names(&c));
    assert!(cell_names(&c).iter().any(|n| n.starts_with("u0/")));
    read_sdc(
        &reg,
        &mut c,
        "create_clock -name clk -period 10 [get_ports clk]\n",
    );
    report_summary(&reg, &mut c).unwrap();
}

/// With the flat default the stage has nothing to expand and changes nothing.
#[test]
fn expand_leaves_a_flat_netlist_as_it_is() {
    let reg = registry();
    let mut c = ctx_of(&reg, &[], reg_design());
    steps(&reg, &mut c, &["lower", "map"]);
    let before = c.db.snapshot().epoch;
    let out = call(&reg, &mut c, "expand", json!({})).unwrap();
    assert_eq!(out["scopes"], 0, "{out}");
    assert_eq!(out["copies"], 0, "{out}");
    assert_eq!(c.db.snapshot().epoch, before);
}

/// #1824: `synthesize` under `hier.mode = shared` on a module that two instances use runs the
/// whole default flow (it was `DB0225` before the stage `expand`).
#[test]
fn synthesize_runs_on_a_module_used_twice_in_shared_mode() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), reg_design());
    for (k, v) in [
        ("synth.wire.site", KnobValue::List(vec!["unithd".into()])),
        (
            "synth.wire.io_layers_horizontal",
            KnobValue::List(vec!["met3".into()]),
        ),
        (
            "synth.wire.io_layers_vertical",
            KnobValue::List(vec!["met2".into()]),
        ),
    ] {
        c.env.knobs.insert(k.to_owned(), v);
    }
    read_sdc(
        &reg,
        &mut c,
        "create_clock -name clk -period 10 [get_ports clk]\n",
    );
    let out = crate::synth_check::call(&reg, &mut c, "synthesize", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    let stages: Vec<&str> = out["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        stages.contains(&"expand") && !stages.contains(&"uniquify"),
        "{stages:?}"
    );
    assert_eq!(live_modules(&c), 1);
    assert!(cell_names(&c).iter().any(|n| n.starts_with("u1/")));
}

/// `dadd` (a 16-bit adder) and a top with two instances of it, `u0` and `u1`.
fn adder_twice_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("dadd").unwrap();
    let a = input(&mut ir, m, "a", 16);
    let b = input(&mut ir, m, "b", 16);
    let y = nary(&mut ir, m, OpKind::Add, &[a, b]);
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
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 16);
    let b = input(&mut ir, top, "b", 16);
    for name in ["u0", "u1"] {
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: m,
                    name,
                    args: &[a, b],
                },
                None,
                None,
            )
            .unwrap();
        let y = ValueId::new(ir.op_results(u).start);
        let out = format!("s_{name}");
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

/// The trial map of the stage `datapath` holds the shared adder module twice; the timer needs one
/// instance of each module, so the trial copies it first (`DB0225` without the copy). A site is
/// timed in every copy and keeps the worst: only `u1` is critical here (its output must be ready
/// 2 ps after the clock edge), and the region, which has the adder of `u0` as its first copy,
/// leaves the smallest adder for a faster one. With only the first copy timed (`u0` has all the
/// time there is) the region keeps the smallest adder, Brent-Kung.
#[test]
fn the_datapath_trial_times_a_shared_adder_module() {
    let reg = registry();
    let (ir, top) = adder_twice_design();
    let mut c = ctx_of(&reg, &shared(0), (ir, top));
    read_sdc(
        &reg,
        &mut c,
        "create_clock -name v -period 4000\n\
         set_input_delay 0 -clock v [get_ports {a* b*}]\n\
         set_output_delay 0 -clock v [get_ports s_u0]\n\
         set_output_delay 3998 -clock v [get_ports s_u1]\n",
    );
    steps(&reg, &mut c, &["lower"]);
    let dp = call(&reg, &mut c, "datapath", json!({}))
        .unwrap_or_else(|e| panic!("datapath: {} {}", e.code().as_str(), e.message));
    let r = &dp["report"][0];
    assert_eq!(r["base"], "brent_kung", "{dp}");
    assert_ne!(r["chosen"], "brent_kung", "{dp}");
    assert_eq!(r["status"], "chosen", "{dp}");
}
