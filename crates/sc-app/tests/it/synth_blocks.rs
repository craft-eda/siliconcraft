//! Flat synthesis with blocks (`design.block`) and the flat copy: the stage `lower`, the stages
//! after it and the checks that read the copy (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: the fixtures name their values by one letter"
)]

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValue, KnobValues};
use craft_bit::{BIT, BitIr};
use craft_cmd_base::BuildId;
use craft_db::Db;
use craft_kernel::Ctx;
use craft_word::{Bits, OpKind, OpSpec, Reset, ResetKind, ValueId, WModuleId, WordIr};
use sc_app::Registry;
use sc_synth::{TOPS, Tops};
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

pub(crate) fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    ValueId::new(ir.op_results(op).start)
}

pub(crate) fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Nary { kind, args }, None, None)
        .unwrap();
    ValueId::new(ir.op_results(op).start)
}

pub(crate) fn constant(ir: &mut WordIr, m: WModuleId, width: u32, v: u64) -> ValueId {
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

pub(crate) fn ctx_of(
    reg: &Registry,
    set: &[(&str, KnobValue)],
    design: (WordIr, WModuleId),
) -> Ctx {
    ctx_of_libs(reg, set, design, crate::synth_lower::sky130().clone())
}

/// [`ctx_of`] with the libraries `libs`.
pub(crate) fn ctx_of_libs(
    reg: &Registry,
    set: &[(&str, KnobValue)],
    design: (WordIr, WModuleId),
    libs: craft_db::LibSet,
) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // The tests run the self-checks (`run.self_check` is off by default).
    knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(true),
    );
    for (k, v) in set {
        knobs.insert((*k).to_owned(), v.clone());
    }
    c.env.knobs = knobs;
    let (word, top) = design;
    let mut t = c.db.begin();
    t.set_libs(libs).unwrap();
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

/// Declares the definition `module` a block.
fn block(reg: &Registry, c: &mut Ctx, module: &str) {
    call(reg, c, "design.block", json!({ "module": module })).unwrap();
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
    let all = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| gates_of_kind(ir, n))
        .count();
    u32::try_from(all - unread).unwrap()
}

fn gates_of_kind(ir: &BitIr, n: craft_bit::NodeId) -> bool {
    matches!(
        ir.node_kind(n),
        craft_bit::NodeKind::And | craft_bit::NodeKind::Xor
    )
}

#[test]
fn flat_mode_is_unchanged() {
    let reg = registry();
    let mut c = ctx(&reg, &[]);
    let out = lower(&reg, &mut c).unwrap();
    // Three modules were lowered.
    assert_eq!(out["modules"], 3, "{out}");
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

/// A block is a fixed boundary: the constant that every occurrence ties stays outside it, and
/// the gates of the block do not depend on it. The sign-off of the netlist with the block as a
/// module passes.
#[test]
fn a_block_takes_no_fact_from_its_occurrences() {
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
    assert_eq!(gates(&ir, "leaf"), 4, "the block keeps its `flush` logic");
    steps(&reg, &mut c, &["map"]);
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
}

/// `leaf` (`y = flush ? 0 : a & b`) with three instances `u0` to `u2`; `ties[k]` is the constant
/// that `u<k>` ties `flush` to, or a top input when `None`.
fn leaf_used_three_times(ties: [Option<u64>; 3]) -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let l = leaf(&mut ir, "leaf");
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    let free = input(&mut ir, top, "flush", 1);
    for (k, tie) in ties.into_iter().enumerate() {
        let flush = tie.map_or(free, |v| constant(&mut ir, top, 1, v));
        let name = format!("u{k}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: l,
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

/// A block used three times is one Bit IR module through `map`, and its gate count does not
/// depend on the constants that its instances tie.
#[test]
fn a_block_used_three_times_is_one_module_whatever_its_instances_tie() {
    let reg = registry();
    let mut counts = Vec::new();
    for ties in [
        [Some(0), Some(0), Some(0)],
        [Some(0), Some(1), None],
        [None, None, None],
    ] {
        let mut c = ctx_of(&reg, &[], leaf_used_three_times(ties));
        block(&reg, &mut c, "leaf");
        steps(&reg, &mut c, &["lower", "dce", "map"]);
        let ir = bit(&c);
        let leaves: Vec<String> = live_names(&ir)
            .into_iter()
            .filter(|n| n.starts_with("leaf"))
            .collect();
        assert_eq!(leaves, ["leaf"], "{ties:?}");
        counts.push(gates(&ir, "leaf"));
    }
    assert_eq!(counts, [4, 4, 4]);
}

/// Runs the commands in order, each with no parameters.
///
/// The stage `uniquify` runs with `buffering = logical`, which has no unit mode, so it makes the
/// copies that the tests of the copies and of the timing reports read.
pub(crate) fn steps(reg: &Registry, c: &mut Ctx, ids: &[&str]) {
    for id in ids {
        let params = if *id == "uniquify" {
            json!({"buffering": "logical"})
        } else {
            json!({})
        };
        call(reg, c, id, params)
            .unwrap_or_else(|e| panic!("{id}: {} {}", e.code().as_str(), e.message));
    }
}

/// Runs the stage `id` of `synthesize` when it is one (`lower`, `dce`, `map`, `uniquify`), else
/// the registered command of that id.
pub(crate) fn call(reg: &Registry, c: &mut Ctx, id: &str, p: Value) -> Result<Value, Diagnostic> {
    if matches!(
        id,
        "lower" | "datapath" | "dce" | "logic_opt" | "map" | "uniquify" | "remap" | "ties"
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

/// The names of the cells of every module of the design, sorted (a cell of each copy of a block
/// counts once for each copy).
fn all_cell_names(c: &Ctx) -> Vec<String> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let mut v: Vec<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| d.inst_name(i).into_owned())
        .collect();
    v.sort();
    v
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
            .state_of(craft_core::id::ScopeId::new(1)),
        craft_db::hierarchy::ScopeState::Dissolved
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
        .filter(|&i| *d.insts.alive.get(i) && d.insts.keep_of(craft_core::id::InstId::new(i)))
        .map(|i| d.inst_name(i).into_owned())
        .filter(|n| n.contains("$pin"))
        .collect();
    assert_eq!(kept, ["u0/y$pin"]);
    // The stage `map` wrote one row of the record for the buffer: scope `u0` (a dissolved scope
    // of the record), the scalar output `y`, and the flat name of the cell.
    let snap = c.db.snapshot();
    let rec = snap
        .design
        .ext::<craft_db::HierRecord>(&craft_db::HIER)
        .unwrap();
    assert_eq!(rec.buffers().len(), 1, "{:?}", rec.buffers());
    let b = &rec.buffers()[0];
    assert_eq!(
        craft_db::hierarchy::scope_path(&snap.design, b.inst),
        Some("u0")
    );
    assert_eq!(
        (rec.str(b.name), b.bit, b.dir, rec.str(b.cell)),
        ("y", None, 1, "u0/y$pin")
    );
}

/// A pin of an instance of a block that a constraint names: its bit takes no fact at any
/// occurrence of the module (here the constant that both instances tie), no buffer is made, and
/// the note `SYN0140` says what was kept out.
#[test]
fn a_named_pin_of_a_block_instance_keeps_its_constant_out_of_the_module() {
    let reg = registry();
    let mut c = ctx(&reg, &[]);
    block(&reg, &mut c, "leaf");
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
    // The pin is recorded once.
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
    let rec = snap
        .design
        .ext::<craft_db::HierRecord>(&craft_db::HIER)
        .unwrap();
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

/// A block stays a module through `uniquify`, and the golden side keeps it as a module too.
#[test]
fn the_check_passes_after_the_uniquify_with_a_block() {
    let reg = registry();
    let (ir, top, _) = deep_design();
    let mut c = ctx_of(&reg, &[], (ir, top));
    call(&reg, &mut c, "design.block", json!({"module": "small"})).unwrap();
    steps(&reg, &mut c, &["lower", "map", "uniquify"]);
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

/// One `leaf` with two instances that tie `flush` to the held register of `top`: after the hold
/// step both tie 0.
fn held_block_design() -> (WordIr, WModuleId) {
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
    vec![
        (
            "equiv.resets",
            KnobValue::Map([("rst".to_owned(), "high".to_owned())].into()),
        ),
        (
            "equiv.clock",
            KnobValue::List(vec!["clk".into(), "posedge".into()]),
        ),
    ]
}

/// A hold constant does not fold into a port bit of an instance of a block, whether or not a
/// constraint names the pin: a block is a fixed boundary.
#[test]
fn a_hold_constant_does_not_fold_into_a_block_instance() {
    let reg = registry();
    // No constraint: both instances tie the hold constant, and the module keeps `flush`.
    let mut c = ctx_of(&reg, &hold_knobs(), held_block_design());
    block(&reg, &mut c, "leaf");
    steps(&reg, &mut c, &["lower", "dce"]);
    assert_eq!(
        gates(&bit(&c), "leaf"),
        4,
        "the hold constant reached the block"
    );
    // A constraint names the pin at one instance: the same.
    let mut c = ctx_of(&reg, &hold_knobs(), held_block_design());
    block(&reg, &mut c, "leaf");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("d.sdc");
    std::fs::write(&file, "set_false_path -through [get_pins u0/flush]\n").unwrap();
    call(&reg, &mut c, "io.read_sdc", json!({"files": [file]})).unwrap();
    steps(&reg, &mut c, &["lower", "dce"]);
    assert_eq!(gates(&bit(&c), "leaf"), 4, "the named pin folded");
    steps(&reg, &mut c, &["map"]);
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
}

/// The command leaves one module, and the flow after it maps and checks that module.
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

/// A design of one module has nothing to copy, and the record of the copy is still made, so
/// `synth.check` does not report `SYN1117`.
#[test]
fn a_flat_design_without_instances_checks() {
    let reg = registry();
    let rig = crate::synth_check::rig();
    let mut c = ctx_of(&reg, &[], one_module());
    rig.attach(&mut c);
    let out = lower(&reg, &mut c).unwrap();
    assert_eq!(out["inline"]["modules_after"], 1, "{out}");
    let rec = c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().copied();
    assert!(rec);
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
    assert!(!snap.design.ext::<Tops>(&TOPS).unwrap().copied());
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
    assert!(snap.design.ext::<Tops>(&TOPS).unwrap().copied());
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
    assert!(snap.design.ext::<Tops>(&TOPS).unwrap().copied());
}

/// The modules below a block are copied into it: the block `mid` keeps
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
    assert!(snap.design.ext::<Tops>(&TOPS).unwrap().copied());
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
    assert!(craft_db::hierarchy::scoped(d).is_some());
    let paths: Vec<&str> = craft_db::TopScopes::of(d).iter().map(|h| h.path).collect();
    assert_eq!(paths, ["", "w", "w/m1", "w/m2"], "{paths:?}");
    assert!(
        craft_db::TopScopes::of(d)
            .iter()
            .skip(1)
            .all(|h| h.state == craft_db::hierarchy::ScopeState::Dissolved)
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
        // `small` is a Verilog keyword, so the writer escapes it; the block is one module.
        v.contains("module \\small ") && v.contains("module top") && !v.contains("small_1"),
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

/// `adder(clk, a, b)`: a register on `a + b` (16 bits, the critical path of the design) as `y`, and
/// the constant 1 as `k` (a tie cell after the map); `top` has three instances of it, `u0` to
/// `u2`, with the inputs of its own.
fn block_three_times() -> (WordIr, WModuleId) {
    block_times(3, true)
}

/// [`block_three_times`] with `uses` instances, and with the constant output `k` only when
/// `constant_out` is set.
fn block_times(uses: usize, constant_out: bool) -> (WordIr, WModuleId) {
    block_times_with(uses, constant_out, false)
}

/// [`block_times`] with `invert_clock`: the clock of the instance `u1` goes through an inverter.
fn block_times_with(uses: usize, constant_out: bool, invert_clock: bool) -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("adder").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let a = input(&mut ir, m, "a", 16);
    let b = input(&mut ir, m, "b", 16);
    let sum = nary(&mut ir, m, OpKind::Add, &[a, b]);
    let q = {
        let op = ir
            .add_op(
                m,
                OpSpec::Reg {
                    name: "q[15:0]",
                    clk,
                    d: sum,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        ValueId::new(ir.op_results(op).start)
    };
    let one = constant(&mut ir, m, 1, 1);
    let outs: &[(&str, ValueId)] = if constant_out {
        &[("y", q), ("k", one)]
    } else {
        &[("y", q)]
    };
    for &(name, value) in outs {
        ir.add_op(m, OpSpec::Output { name, value }, None, None)
            .unwrap();
    }
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let a = input(&mut ir, top, "a", 16);
    let b = input(&mut ir, top, "b", 16);
    for k in 0..uses {
        let name = format!("u{k}");
        let args = if k == 1 { [clk, b, a] } else { [clk, a, b] };
        let args = if invert_clock && k == 1 {
            [nary(&mut ir, top, OpKind::Not, &[clk]), args[1], args[2]]
        } else {
            args
        };
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: m,
                    name: &name,
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        for (j, port) in ["y", "k"].into_iter().take(outs.len()).enumerate() {
            let v = ValueId::new(ir.op_results(u).start + u32::try_from(j).unwrap());
            let out = format!("{port}{k}");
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

const THREE_USES_SDC: &str = "create_clock -name clk -period 1 [get_ports clk]\n\
     set_input_delay 0.1 -clock clk [get_ports {a[*] b[*]}]\n\
     set_output_delay 0.1 -clock clk [all_outputs]\n";

/// A context for `synthesize` on `design` with the block `adder`, the wire knobs of the trial
/// placement and the constraints `sdc`.
fn block_synth_ctx(reg: &Registry, design: (WordIr, WModuleId), sdc: &str) -> Ctx {
    let mut c = ctx_of(reg, &[], design);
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
    read_sdc(reg, &mut c, sdc);
    call(reg, &mut c, "design.block", json!({"module": "adder"})).unwrap();
    c
}

/// Runs `synthesize` with `params`; the output and the notes of the stage `uniquify` (code and
/// message).
fn synthesize(
    reg: &Registry,
    c: &mut Ctx,
    params: Value,
) -> (Value, Vec<(String, String)>, Vec<String>) {
    let out = crate::synth_check::call(reg, c, "synthesize", params).unwrap_or_else(|e| {
        let all: Vec<String> = c
            .env
            .events
            .take_sorted()
            .0
            .into_iter()
            .map(|(_, _, d)| format!("{} {}", d.code().as_str(), d.message))
            .collect();
        panic!("{} {}\n{all:#?}", e.code().as_str(), e.message)
    });
    let (events, metrics) = c.env.events.take_sorted();
    let notes = events
        .into_iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message))
        .filter(|(code, _)| code == "APP1473" || code == "APP1474")
        .collect();
    let metrics = metrics.into_iter().map(|m| m.name).collect();
    (out, notes, metrics)
}

/// The live modules of the design, by name.
fn live_module_names(c: &Ctx) -> Vec<String> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    (0..d.modules.len())
        .filter(|&m| *d.modules.alive.get(m))
        .map(|m| craft_core::names::NameLookup::name(d, *d.modules.name.get(m)).to_owned())
        .collect()
}

/// How many times the Verilog text declares the module `name`.
fn declared(v: &str, name: &str) -> usize {
    format!("\n{v}")
        .split("\nmodule ")
        .skip(1)
        .filter(|b| b.starts_with(name) && b[name.len()..].starts_with([' ', '\n', '(', '\t']))
        .count()
}

/// A block used three times goes through the default `synthesize` (`buffering = full`, `scan`
/// off) with no copy: the stage `uniquify` keeps the block as one unit (the note `APP1474`, the
/// output `units`), the design has the two modules `adder` and `top`, `synth.check` proves the
/// netlist, `io.write_verilog` writes `module adder` once, and one and eight threads write the
/// same bytes.
/// Mutation: a stage that always copies gives `copies` 2 and three modules.
#[test]
fn a_block_used_three_times_stays_one_unit_through_the_default_synthesize() {
    let reg = registry();
    let run = |threads: usize| {
        craft_kernel::run_at(threads, || {
            let mut c = block_synth_ctx(&reg, block_three_times(), THREE_USES_SDC);
            let (out, notes, metrics) = synthesize(&reg, &mut c, json!({"buffering": "full"}));
            let check = call(&reg, &mut c, "synth.check", json!({}))
                .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
            (
                out,
                notes,
                metrics,
                check,
                live_module_names(&c),
                verilog(&reg, &mut c),
            )
        })
        .unwrap()
    };
    let (out, notes, metrics, check, names, v) = run(1);
    assert_eq!(out["uniquify"]["copies"], 0, "{out}");
    assert_eq!(out["uniquify"]["blocks_units"], 1, "{out}");
    assert_eq!(
        out["uniquify"]["units"],
        json!([{"module": "adder", "instances": 3}]),
        "{out}"
    );
    assert!(out["uniquify"].get("reason").is_none(), "{out}");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, "APP1474", "{notes:?}");
    assert!(notes[0].1.contains("1 blocks kept as units"), "{notes:?}");
    assert!(notes[0].1.contains("`adder` (3 instances)"), "{notes:?}");
    // The pass did not run: it recorded no metric.
    assert!(
        metrics.iter().all(|m| !m.starts_with("synth.uniquify.")),
        "{metrics:?}"
    );
    assert_eq!(check["outputs_different"], 0, "{check}");
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(sorted, ["adder", "top"], "{names:?}");
    assert_eq!(declared(&v, "adder"), 1, "{v}");
    assert_eq!(declared(&v, "adder_1"), 0, "{v}");
    // The late stages edited the block once: its tie cell is in the block.
    assert!(v.contains("conb"), "{v}");
    let again = run(8);
    assert_eq!((again.0, again.4, again.5), (out, names, v));
}

/// With `scan` on a block used three times goes through the full default `synthesize` on copies:
/// the stage `uniquify` gives each use a module of its own (the note `APP1473` names `scan`), the
/// late stages (`remap`, `ties`, `scan`, `buffer`) edit the copies without `DB0021`,
/// `synth.check` proves the netlist and `io.write_verilog` writes it.
#[test]
fn a_block_used_three_times_goes_through_the_full_default_synthesize_with_scan() {
    let reg = registry();
    let mut c = block_synth_ctx(&reg, block_three_times(), THREE_USES_SDC);
    let (out, notes, metrics) =
        synthesize(&reg, &mut c, json!({"buffering": "full", "scan": true}));
    assert_eq!(out["uniquify"]["copies"], 2, "{out}");
    assert!(out["uniquify"].get("units").is_none(), "{out}");
    let reason = out["uniquify"]["reason"].as_str().unwrap();
    assert!(reason.contains("`scan` is on"), "{reason}");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, "APP1473", "{notes:?}");
    assert!(
        notes[0].1.contains("copies made because `scan` is on"),
        "{notes:?}"
    );
    // The runner ran the pass: it recorded its metrics (the control of the one-instance test).
    assert!(
        metrics.iter().any(|m| m.starts_with("synth.uniquify.")),
        "no metric of the pass"
    );
    let names = live_module_names(&c);
    for want in ["adder", "adder_1", "adder_2", "top"] {
        assert!(names.iter().any(|n| n == want), "{want} in {names:?}");
    }
    let check = call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    assert_eq!(check["outputs_different"], 0, "{check}");
    let v = verilog(&reg, &mut c);
    for m in ["adder", "adder_1", "adder_2", "top"] {
        assert!(v.contains(&format!("module {m}")), "{m}\n{v}");
    }
    // The late stages edited inside each copy: every module has its own tie cell (the stage
    // `ties`, the constant output `k`) and its own scan flops (the stage `scan` and the
    // test-ready map), so none of them was refused as an edit inside a shared block.
    let text = format!("\n{v}");
    for m in ["adder", "adder_1", "adder_2"] {
        let body = text
            .split("\nmodule ")
            .find(|b| b.starts_with(m) && b[m.len()..].starts_with([' ', '\n', '(']))
            .unwrap_or_else(|| panic!("module {m}\n{v}"));
        let body = body.split("\nendmodule").next().unwrap();
        assert!(body.contains("conb"), "no tie cell in {m}\n{body}");
        assert!(body.contains("sdf"), "no scan flop in {m}\n{body}");
    }
}

/// A design the block constraints or the exchange refuse gets copies, and the note `APP1473`
/// names the code of the refusal. Mutation: a stage that fails on the refusal, or that keeps the
/// units, breaks both cases.
#[test]
fn a_refused_design_gets_copies_and_the_note_names_the_code() {
    let reg = registry();
    for (design, extra, code) in [
        (
            block_three_times(),
            "set_false_path -through [get_pins u0/*/*]\n",
            "TIM0838",
        ),
        (block_times_with(3, true, true), "", "TIM0836"),
    ] {
        let mut c = block_synth_ctx(&reg, design, &format!("{THREE_USES_SDC}{extra}"));
        let (out, notes, _) = synthesize(&reg, &mut c, json!({"buffering": "off"}));
        assert_eq!(out["uniquify"]["copies"], 2, "{code} {out}");
        let reason = out["uniquify"]["reason"].as_str().unwrap();
        assert!(reason.starts_with(&format!("{code}: ")), "{reason}");
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].0, "APP1473", "{notes:?}");
        assert!(
            notes[0]
                .1
                .contains(&format!("copies made because {code}: ")),
            "{notes:?}"
        );
        assert_eq!(live_module_names(&c).len(), 4, "{code}");
    }
}

/// `buffering = logical` has no unit mode: the stage makes the copies and names the choice, and
/// so does `opt.buffer.topology = logical` with the stage alone.
#[test]
fn logical_buffering_gets_copies_and_the_note_names_the_choice() {
    let reg = registry();
    let mut c = block_synth_ctx(&reg, block_three_times(), THREE_USES_SDC);
    let (out, notes, _) = synthesize(&reg, &mut c, json!({"buffering": "logical"}));
    assert_eq!(out["uniquify"]["copies"], 2, "{out}");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, "APP1473", "{notes:?}");
    assert!(notes[0].1.contains("`buffering` is `logical`"), "{notes:?}");
    assert_eq!(live_module_names(&c).len(), 4);

    let mut c = block_synth_ctx(&reg, block_three_times(), THREE_USES_SDC);
    c.env.knobs.insert(
        "opt.buffer.topology".to_owned(),
        KnobValue::Str("logical".into()),
    );
    let (out, notes, _) = synthesize(&reg, &mut c, json!({"buffering": "off"}));
    assert_eq!(out["uniquify"]["copies"], 2, "{out}");
    assert!(
        notes[0].1.contains("`opt.buffer.topology` is `logical`"),
        "{notes:?}"
    );
}

/// The setup repair of the stage `buffer` (`opt.buffer.setup`), the buffered timing model
/// (`timing.buffered`) and `copy_blocks` each make the stage copy the blocks, with the choice
/// named in the note. Mutation: a stage that ignores one of them keeps the block as a unit.
#[test]
fn the_setup_repair_the_buffered_model_and_copy_blocks_get_copies() {
    let reg = registry();
    for (knob, want, params) in [
        (
            Some(("opt.buffer.setup", KnobValue::Bool(true))),
            "`opt.buffer.setup` is on",
            json!({"buffering": "off"}),
        ),
        (
            Some(("timing.buffered", KnobValue::Str("on".into()))),
            "`timing.buffered` is `on`",
            json!({"buffering": "off"}),
        ),
        (
            None,
            "`copy_blocks` is given",
            json!({"buffering": "off", "copy_blocks": true}),
        ),
    ] {
        let mut c = block_synth_ctx(&reg, block_three_times(), THREE_USES_SDC);
        if let Some((k, v)) = knob {
            c.env.knobs.insert(k.to_owned(), v);
        }
        let (out, notes, _) = synthesize(&reg, &mut c, params);
        assert_eq!(out["uniquify"]["copies"], 2, "{want} {out}");
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].0, "APP1473", "{notes:?}");
        assert!(notes[0].1.contains(want), "{want} {notes:?}");
        assert_eq!(live_module_names(&c).len(), 4, "{want}");
    }
}

const PIN_BLOCK_SYNTHESIZE: &str =
    "3cafccec672534913153b548f723c6757c11bc745bdb33312acfd8340aa0b2ae";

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

#[test]
fn flat_only_is_an_unknown_parameter() {
    let reg = registry();
    let mut c = ctx(&reg, &[]);
    lower(&reg, &mut c).unwrap();
    let e = call(&reg, &mut c, "dce", json!({"flat_only": true})).unwrap_err();
    assert_eq!(e.code().as_str(), "API0001", "{}", e.message);
    assert!(e.message.contains("flat_only"), "{}", e.message);
}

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
            Some(craft_core::id::DpRegionId::new(0)),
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
    knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(true),
    );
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
    use craft_core::id::DpRegionId;
    let reg = registry();
    let mut c = marked_ctx(&reg, mul_pair(false, false));
    lower(&reg, &mut c).unwrap();
    let snap = c.db.snapshot();
    let d = &snap.design;
    let id = DpRegionId::new;
    let sum = d.dp_regions.record(id(1)).unwrap();
    let original = d.dp_regions.record(id(2)).unwrap();
    assert_eq!(sum.kind, craft_db::ArithKind::Sum);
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
        assert_eq!((srec.kind, srec.parent), (craft_db::ArithKind::Sum, None));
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
    use craft_core::id::DpRegionId;
    use craft_db::Role;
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
            d.dp_regions.is_alive(craft_core::id::DpRegionId::new(r)),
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
            Some(craft_core::id::DpRegionId::new(0)),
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
    use craft_core::id::DpRegionId;
    let reg = registry();
    let (word, top) = and_pair();
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(true),
    );
    c.env.knobs = knobs;
    let mut t = c.db.begin();
    t.set_libs(crate::synth_lower::sky130().clone()).unwrap();
    t.add_dp_region_with(
        "mul",
        craft_db::ArithRecord {
            kind: craft_db::ArithKind::Sum,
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
    let report = craft_bit::verify_with(bit, &d.dp_regions, d.libs.as_deref());
    let errors: Vec<_> = report
        .diags
        .iter()
        .filter(|x| x.severity() == craft_api::diag::Severity::Error)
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
pub(crate) fn read_sdc(reg: &Registry, c: &mut Ctx, text: &str) {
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

/// `synth.check` reads the buffer of a kept pin as a buffer: the golden side has no such cell,
/// and the netlist is still proved equal. A netlist whose buffer is an inverter is different.
#[test]
fn the_check_reads_the_buffer_of_a_kept_pin_as_a_buffer() {
    use craft_core::id::{InstId, LibCellId};
    use craft_core::names::NameLookup;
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
        .add_inst(scope, &local, parent, craft_db::MasterRef::LibCell(inv))
        .unwrap();
    let a = t.add_pin(g, "A").unwrap();
    let y = t.add_pin(g, "Y").unwrap();
    t.connect(a, Some(input)).unwrap();
    t.connect(y, Some(output)).unwrap();
    let _ = t.commit("swap the buffer for an inverter");
    let e = call(&reg, &mut c, "synth.check", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "CHK0001", "{}", e.message);
}

/// The constraints of the case with three states: a false path through the output pin of `u0`.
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
/// the two states of the hierarchy: a hierarchy that stays as blocks (the pin is a pin of an
/// instance), and a dissolved one that keeps the pin as a boundary buffer. The endpoint behind
/// the pin is untimed in each, and the other two stay timed.
#[test]
fn one_sdc_file_gives_the_same_timed_endpoints_in_the_two_states() {
    let reg = registry();
    // The constraints are read before `lower`, so the dissolved state can keep its pin.
    let state = |blocks: &[&str], more: &[&str], pin_sdc: &str| {
        let mut c = ctx_of(&reg, &[], reg_design());
        for b in blocks {
            block(&reg, &mut c, b);
        }
        read_sdc(&reg, &mut c, pin_sdc);
        steps(&reg, &mut c, &["lower", "map"]);
        steps(&reg, &mut c, more);
        timed(&report_summary(&reg, &mut c).unwrap())
    };
    let dissolved = state(&[], &[], PIN_STATES_SDC);
    let hierarchical = state(&["rleaf"], &["uniquify"], PIN_STATES_SDC);
    assert_eq!(dissolved, hierarchical, "dissolved against hierarchical");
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
    let rec = snap
        .design
        .ext::<craft_db::HierRecord>(&craft_db::HIER)
        .unwrap();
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
    let rec = snap
        .design
        .ext::<craft_db::HierRecord>(&craft_db::HIER)
        .unwrap();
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
            craft_db::MasterRef::LibCell(l) => Some((
                d.inst_name(i).into_owned(),
                d.libs.as_deref().unwrap().master(l).name.clone(),
            )),
            craft_db::MasterRef::Module(_) => None,
        })
        .collect();
    v.sort();
    v
}

/// A master name and its pins with their nets.
type Shape = (String, Vec<(String, Option<u32>)>);

fn inst_shape(c: &Ctx, name: &str) -> Option<Shape> {
    use craft_core::names::NameLookup;
    let snap = c.db.snapshot();
    let d = &snap.design;
    let i = (0..d.insts.len()).find(|&i| *d.insts.alive.get(i) && d.inst_name(i) == name)?;
    let craft_db::MasterRef::LibCell(l) = *d.insts.master.get(i) else {
        return None;
    };
    let mut pins: Vec<(String, Option<u32>)> = d
        .pins_of(craft_core::id::InstId::new(i))
        .into_iter()
        .map(|p| {
            (
                d.name(*d.pins.port.get(p.raw())).to_owned(),
                d.pins.net.get(p.raw()).map(craft_core::id::NetId::raw),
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
        assert!(d.insts.keep_of(craft_core::id::InstId::new(i)));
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
        // The rows of this small design have no room for the larger cells: they stay off the sites.
        run(
            &mut c,
            "optimize",
            json!({"phases": [phase], "legalize_changed": false}),
        );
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

/// The number of live modules of the design.
fn live_modules(c: &Ctx) -> usize {
    let snap = c.db.snapshot();
    let d = &snap.design;
    (0..d.modules.len())
        .filter(|&m| *d.modules.alive.get(m))
        .count()
}

/// A design where every module has one instance is not touched: the epoch stays.
#[test]
fn uniquify_leaves_a_one_instance_netlist_as_it_is() {
    let reg = registry();
    let mut c = ctx_of(&reg, &[], reg_design());
    steps(&reg, &mut c, &["lower", "map"]);
    let before = c.db.snapshot().epoch;
    let _ = c.env.events.take_sorted();
    let out = call(&reg, &mut c, "uniquify", json!({})).unwrap();
    assert_eq!(out["copies"], 0, "{out}");
    assert!(
        out.get("units").is_none() && out.get("reason").is_none(),
        "{out}"
    );
    assert_eq!(c.db.snapshot().epoch, before);
    // The stage returned before the runner: the pass recorded no metric.
    let (_, metrics) = c.env.events.take_sorted();
    let names: Vec<&str> = metrics.iter().map(|m| m.name.as_str()).collect();
    assert!(
        names.iter().all(|n| !n.starts_with("synth.uniquify.")),
        "{names:?}"
    );
}

/// The metrics of the stage `map` are the same at 1 and 8 threads: the same names and values. The
/// exact passes of the cover run in rounds only above one thread.
#[test]
fn the_metrics_of_map_do_not_depend_on_the_thread_count() {
    let run = |threads: usize| {
        craft_kernel::run_at(threads, || {
            let reg = registry();
            let mut c = ctx_of(&reg, &[], adder_twice_design());
            steps(&reg, &mut c, &["lower"]);
            let _ = c.env.events.take_sorted();
            steps(&reg, &mut c, &["map"]);
            let (_, metrics) = c.env.events.take_sorted();
            metrics
                .iter()
                .map(|m| (m.name.clone(), m.value.to_bits()))
                .collect::<Vec<_>>()
        })
        .unwrap()
    };
    let (one, eight) = (run(1), run(8));
    let passes = one.iter().find(|m| m.0 == "synth.map.exact_passes");
    assert!(f64::from_bits(passes.unwrap().1) >= 1.0, "{one:?}");
    assert_eq!(one, eight);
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

/// The trial map of the stage `datapath` holds the adder block twice; the timer needs one
/// instance of each module, so the trial copies it first (`DB0225` without the copy). A site is
/// timed in every copy and keeps the worst: only `u1` is critical here (its output must be ready
/// 2 ps after the clock edge), and the region, which has the adder of `u0` as its first copy,
/// leaves the smallest adder for a faster one. With only the first copy timed (`u0` has all the
/// time there is) the region keeps the smallest adder, Brent-Kung.
#[test]
fn the_datapath_trial_times_a_block_used_twice() {
    let reg = registry();
    let (ir, top) = adder_twice_design();
    let mut c = ctx_of(&reg, &[], (ir, top));
    block(&reg, &mut c, "dadd");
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

/// A block (`blk`) that holds a plain child (`small`) and a block (`mid`, which holds a `small`
/// too): two parents get a copy (`blk` and `mid`), each with its own regions, and the `mid`
/// inside `blk` stays an instance.
#[test]
fn a_block_holding_a_block_and_a_plain_child_is_copied_in_two_plans() {
    let reg = registry();
    // `small` is no block and is copied into its parents; `blk` and `mid` are blocks.
    let mut c = ctx_of(&reg, &[], two_parents());
    block(&reg, &mut c, "blk");
    block(&reg, &mut c, "mid");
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

/// A design and the blocks it declares.
type Case<'a> = (fn() -> (WordIr, WModuleId), &'a [&'a str]);

/// The flow with blocks gives the same netlist at 1 and 8 threads, with two plans.
#[test]
fn the_flow_with_blocks_is_the_same_at_one_and_eight_threads() {
    let reg = registry();
    let run = |threads: usize, (d, blocks): Case<'_>| {
        craft_kernel::run_at(threads, || {
            let mut c = ctx_of(&reg, &[], d());
            for b in blocks {
                block(&reg, &mut c, b);
            }
            steps(&reg, &mut c, &["lower", "map"]);
            verilog(&reg, &mut c)
        })
        .unwrap()
    };
    let deep: Case<'_> = (deep_like, &["mid"]);
    assert_eq!(run(1, deep), run(8, deep));
    let two: Case<'_> = (two_parents, &["blk", "mid"]);
    assert_eq!(run(1, two), run(8, two));
}

fn deep_like() -> (WordIr, WModuleId) {
    let (ir, top, _) = deep_design();
    (ir, top)
}

/// The same with a block that holds a path-named block (`gen_mux.wr/m1`).
#[test]
fn the_check_passes_after_the_uniquify_inside_a_block() {
    let reg = registry();
    let (ir, top, _) = boundary_design();
    let mut c = ctx_of(&reg, &[], (ir, top));
    block(&reg, &mut c, "outer");
    block(&reg, &mut c, "mid");
    steps(&reg, &mut c, &["lower", "map", "uniquify"]);
    assert!(live_modules(&c) >= 2);
    let out = call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    assert_eq!(out["outputs_different"], 0, "{out}");
}

/// `design()` plus `wrap`: two flops `q1` and `q2` on the same input (an equal pair), each read by
/// an output, and one instance `w` of it in `top`. `wrap` has one occurrence, so it is no
/// block and the stage `lower` copies it into `top`; `leaf` is a block.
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

/// The whole flow with a block and the register correspondence on (the default):
/// The stage `lower` copies `wrap` into `top` and the stage `dce` merges the equal pair in
/// the copy. `synth.check` finds the recorded relation at its occurrence in the copy, and the
/// relation reaches the record for sign-off by its flat name.
#[test]
fn a_relation_inside_a_copied_module_is_checked_and_recorded() {
    let reg = registry();
    let set = [(
        "equiv.clock",
        KnobValue::List(vec!["clk".to_owned(), "posedge".to_owned()]),
    )];
    let mut c = ctx_of(&reg, &set, pair_design());
    block(&reg, &mut c, "leaf");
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

/// The shape of #1850: the block `outer` holds a path-named instance of the block `mid`
/// (`gen_mux.wr/m1`). The stage `uniquify` gives each use of `outer` its own copy, and each copy
/// keeps its instance of `mid` under that name.
#[test]
fn uniquify_copies_a_block_that_holds_a_path_named_instance_of_a_block() {
    let reg = registry();
    let (ir, top, _) = boundary_design();
    let mut c = ctx_of(&reg, &[], (ir, top));
    block(&reg, &mut c, "outer");
    block(&reg, &mut c, "mid");
    steps(&reg, &mut c, &["lower", "map"]);
    assert!(live_modules(&c) > 1);
    let out = call(&reg, &mut c, "uniquify", json!({}))
        .unwrap_or_else(|e| panic!("{} {}", e.code().as_str(), e.message));
    assert!(out["copies"].as_u64().unwrap() > 0, "{out}");
    assert!(live_modules(&c) >= 2);
    // One path-named instance of `mid` in each of the two copies of `outer`.
    let names = all_cell_names(&c);
    for inst in ["gen_mux.wr/m1", "gen_mux.wr/m2"] {
        assert_eq!(names.iter().filter(|n| *n == inst).count(), 2, "{names:?}");
    }
    report_summary(&reg, &mut c).unwrap();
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

/// The pin `k1/g/y[1]` names a scope that the copy of the block `pp` dissolves; `pp`
/// stays one module that two instances use. The buffer is in that content, so both occurrences
/// have it (a bit named at one occurrence is a bit of the module). The check passes, and the
/// stage `uniquify` gives one row of the record and one cell for each occurrence.
#[test]
fn a_pin_of_a_scope_dissolved_inside_a_block_is_buffered_at_every_occurrence() {
    let reg = registry();
    let mut c = ctx_of(&reg, &[], kept_with_child());
    block(&reg, &mut c, "pp");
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
    assert_eq!(live_modules(&c), 2, "the top and the block");
    steps(&reg, &mut c, &["uniquify"]);
    assert!(live_modules(&c) >= 2, "the block stays a module");
    let snap = c.db.snapshot();
    let d = &snap.design;
    let rec = d.ext::<craft_db::HierRecord>(&craft_db::HIER).unwrap();
    let mut rows: Vec<(String, String)> = rec
        .buffers()
        .iter()
        .map(|b| {
            (
                craft_db::hierarchy::scope_path(d, b.inst)
                    .unwrap()
                    .to_owned(),
                rec.str(b.cell).to_owned(),
            )
        })
        .collect();
    rows.sort();
    // One row for each occurrence: the stage `uniquify` gives each use of the block its own copy.
    let want = vec![("g".to_owned(), "g/y[1]$pin".to_owned()); 2];
    assert_eq!(rows, want);
    let cells = all_cell_names(&c);
    assert_eq!(
        cells.iter().filter(|n| *n == "g/y[1]$pin").count(),
        2,
        "{cells:?}"
    );
    assert_pin_of_k1(&reg, &[], true, &["uniquify"]);
}

/// `leaf` (an `and`) used twice, and two equal parameter sets `leaf_1` and `leaf_2` of it (an
/// `or`), once each: `leaf` is a block, the sets are copied into the top.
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
    let mut c = ctx_of(&reg, &[], two_sets_design());
    block(&reg, &mut c, "leaf");
    // No link names `leaf_1` and `leaf_2`: only the Word IR and its golden copy know them, so
    // the stage `uniquify` must read those names itself.
    let mut t = c.db.begin();
    let rec = t
        .design()
        .ext::<craft_db::HierRecord>(&craft_db::HIER)
        .cloned()
        .unwrap_or_default()
        .with_parameter_sets(&[]);
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("no links");
    steps(&reg, &mut c, &["lower", "map", "uniquify"]);
    let snap = c.db.snapshot();
    let d = &snap.design;
    let word: std::collections::BTreeSet<String> = d
        .ext::<WordIr>(&craft_word::WORD_GOLDEN)
        .unwrap()
        .modules()
        .into_iter()
        .map(|m| {
            d.ext::<WordIr>(&craft_word::WORD_GOLDEN)
                .unwrap()
                .module_name(m)
                .to_owned()
        })
        .collect();
    let rec = d.ext::<craft_db::HierRecord>(&craft_db::HIER).unwrap();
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
    let mut c = ctx_of(&reg, &[], two_sets_design());
    block(&reg, &mut c, "leaf");
    let mut t = c.db.begin();
    let rec = t
        .design()
        .ext::<craft_db::HierRecord>(&craft_db::HIER)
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
        use craft_core::names::NameLookup as _;
        let snap = c.db.snapshot();
        let d = &snap.design;
        let names = |ir: &WordIr| -> Vec<String> {
            ir.modules()
                .into_iter()
                .map(|m| ir.module_name(m).to_owned())
                .collect()
        };
        assert!(
            names(d.ext::<WordIr>(&craft_word::WORD_GOLDEN).unwrap())
                .contains(&"leaf_2".to_owned())
        );
        assert!(!names(d.ext::<WordIr>(&craft_word::WORD).unwrap()).contains(&"leaf_2".to_owned()));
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
    let rec = snap
        .design
        .ext::<craft_db::HierRecord>(&craft_db::HIER)
        .unwrap();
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

/// The knobs of the shared policy are gone: each is an unknown knob (`APP0201`) in `--set`, not
/// ignored.
#[test]
fn a_removed_hier_knob_is_an_unknown_knob() {
    let reg = registry();
    for name in ["mode", "share_min_gates", "copy"] {
        let full = format!("hier.{name}");
        assert!(reg.knob(&full).is_none(), "{full} is registered");
        let e =
            sc_app::resolve::check_set(&reg, &[(full.clone(), KnobValue::Bool(true))]).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0201", "{full}");
        assert!(
            e.message.contains(&format!("unknown knob `{full}`")),
            "{}",
            e.message
        );
    }
}

/// What the stages `remap` and `ties` made of a block used `uses` times with no `uniquify`
/// before them: the outputs of the two stages, the number of live modules, the Verilog and the
/// result of `synth.check`.
fn remap_and_ties(uses: usize, threads: usize) -> (Value, Value, usize, String, Value) {
    let reg = registry();
    craft_kernel::run_at(threads, || {
        let (word, top) = block_times(uses, false);
        let mut c = block_flow(&reg, (word, top));
        let remap = call(&reg, &mut c, "remap", json!({}))
            .unwrap_or_else(|e| panic!("remap: {} {}", e.code().as_str(), e.message));
        let ties = call(&reg, &mut c, "ties", json!({}))
            .unwrap_or_else(|e| panic!("ties: {} {}", e.code().as_str(), e.message));
        let check = call(&reg, &mut c, "synth.check", json!({}))
            .unwrap_or_else(|e| panic!("check: {} {}", e.code().as_str(), e.message));
        let d = c.db.snapshot().design;
        let modules = (0..d.modules.len())
            .filter(|&m| *d.modules.alive.get(m))
            .count();
        (remap, ties, modules, verilog(&reg, &mut c), check)
    })
    .unwrap()
}

/// The flow up to the map, with the block `adder` marked and no `uniquify`.
pub(crate) fn block_flow(reg: &Registry, design: (WordIr, WModuleId)) -> Ctx {
    let mut c = ctx_of(reg, &[], design);
    read_sdc(
        reg,
        &mut c,
        "create_clock -name clk -period 1 [get_ports clk]\n\
         set_input_delay 0.1 -clock clk [get_ports {a[*] b[*]}]\n\
         set_output_delay 0.1 -clock clk [all_outputs]\n",
    );
    call(reg, &mut c, "design.block", json!({"module": "adder"})).unwrap();
    steps(reg, &mut c, &["lower", "map"]);
    c
}

/// `remap` on a block used three times, with no copy of it: it runs on the block alone (`units`
/// of the output: the block with its three instances, then the top), the design keeps its two
/// modules, `synth.check` proves the result, and one and eight threads write the same bytes.
#[test]
fn remap_and_ties_work_on_a_block_used_three_times_without_a_copy() {
    let (remap, ties, modules, v, check) = remap_and_ties(3, 1);
    assert_eq!(modules, 2, "{v}");
    assert_eq!(check["outputs_different"], 0, "{check}");
    let units = remap["units"]
        .as_array()
        .unwrap_or_else(|| panic!("{remap}"));
    assert_eq!(units.len(), 2, "{remap}");
    assert_eq!(units[0]["module"], "adder");
    assert_eq!(units[0]["instances"], 3);
    assert_eq!(units[1]["module"], "top");
    assert_eq!(units[1]["instances"], 1);
    assert_eq!(ties["ties_in_design"], 0, "{ties}");
    assert!(!v.contains("adder_1"), "{v}");
    let again = remap_and_ties(3, 8);
    assert_eq!(
        (again.0, again.1, again.2, again.3),
        (remap, ties, modules, v)
    );
}

/// A block used once is not shared: the stages take the path of a design with no block, with no
/// `units` in the output of the remap.
#[test]
fn a_block_used_once_takes_the_path_of_a_design_without_units() {
    let (remap, _, modules, v, check) = remap_and_ties(1, 1);
    assert!(remap.get("units").is_none(), "{remap}");
    assert_eq!(modules, 2, "{v}");
    assert_eq!(check["outputs_different"], 0, "{check}");
}

/// A constant output of a block used three times is on the `<const1>` net of the block. The stage
/// `ties` ties it once, in the definition of the block (the port moves to the net of the tie
/// cell, `DB0229` allows that one change), and the design keeps its two modules, no copy of the
/// block; `ties_in_design` counts the cell once for each of the three instances, and
/// `synth.check` proves the result.
#[test]
fn a_constant_output_of_a_shared_block_is_tied_once_in_the_block() {
    let reg = registry();
    let mut c = block_flow(&reg, block_three_times());
    let ties = call(&reg, &mut c, "ties", json!({}))
        .unwrap_or_else(|e| panic!("ties: {} {}", e.code().as_str(), e.message));
    assert_eq!(ties["ties_high"], 1, "{ties}");
    assert_eq!(ties["ties_in_design"], 3, "{ties}");
    let check = call(&reg, &mut c, "synth.check", json!({}))
        .unwrap_or_else(|e| panic!("check: {} {}", e.code().as_str(), e.message));
    assert_eq!(check["outputs_different"], 0, "{check}");
    let d = c.db.snapshot().design;
    let modules = (0..d.modules.len())
        .filter(|&m| *d.modules.alive.get(m))
        .count();
    assert_eq!(modules, 2, "{}", verilog(&reg, &mut c));
    // The tie cell is in the block, none in the top.
    let tie_cells = |module: &str| {
        (0..d.insts.len())
            .filter(|&i| *d.insts.alive.get(i))
            .filter(|&i| {
                let m = *d.insts.parent.get(i);
                craft_core::names::NameLookup::name(&d, *d.modules.name.get(m.raw())) == module
            })
            .filter(|&i| d.inst_local(i).starts_with("tie_"))
            .count()
    };
    assert_eq!((tie_cells("adder"), tie_cells("top")), (1, 0));
}
