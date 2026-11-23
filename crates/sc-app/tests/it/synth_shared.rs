//! `synth.lower` with `hier.mode = shared`: the merge of equal modules, the boundary set and
//! the facts that do not cross it (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: the fixtures name their values by one letter"
)]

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
    ctx_of(reg, set, design())
}

fn ctx_of(reg: &Registry, set: &[(&str, KnobValue)], design: (WordIr, WModuleId)) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    for (k, v) in set {
        knobs.insert((*k).to_owned(), v.clone());
    }
    c.env.knobs = knobs;
    let (word, top) = design;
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
    assert_eq!(notes(&mut c, "SYN0134"), Vec::<String>::new());
    assert_eq!(notes(&mut c, "SYN0135"), Vec::<String>::new());
    let snap = c.db.snapshot();
    assert_eq!(
        snap.design.ext::<Tops>(&TOPS).unwrap().applied(),
        Vec::<u32>::new()
    );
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
    assert_eq!(notes(&mut c, "SYN0135"), Vec::<String>::new());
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

// ---- the copy that stops at boundaries ----

/// Runs the commands in order, each with no parameters.
fn steps(reg: &Registry, c: &mut Ctx, ids: &[&str]) {
    for id in ids {
        reg.command(id)
            .unwrap()
            .run_json(c, json!({}))
            .unwrap_or_else(|e| panic!("{id}: {} {}", e.code().as_str(), e.message));
    }
}

fn call(reg: &Registry, c: &mut Ctx, id: &str, p: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(c, p)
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

/// `rleaf` and `rleaf__1` (equal content: a flop on `a`), and `top` with one instance of each,
/// `u0` and `u1`. The leaves have no gate.
fn reg_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let mut leaves = Vec::new();
    for name in ["rleaf", "rleaf__1"] {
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
    let small = ir.add_module("small").unwrap();
    let a = input(&mut ir, small, "a", 1);
    let b = input(&mut ir, small, "b", 1);
    let y = nary(&mut ir, small, OpKind::And, &[a, b]);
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
    let a = input(&mut ir, mid, "a", 1);
    let b = input(&mut ir, mid, "b", 1);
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
    let p = nary(&mut ir, mid, OpKind::Xor, &[x, a]);
    let q = nary(&mut ir, mid, OpKind::Xor, &[x, b]);
    let y = nary(&mut ir, mid, OpKind::And, &[p, q]);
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
    let a = input(&mut ir, wrap, "a", 1);
    let b = input(&mut ir, wrap, "b", 1);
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
    steps(
        reg,
        &mut c,
        &["synth.lower", "synth.remove_unread", "synth.inline"],
    );
    call(
        reg,
        &mut c,
        "synth.remove_unread",
        json!({"flat_only": true}),
    )
    .unwrap();
    steps(reg, &mut c, &["synth.logic_opt", "synth.map"]);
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

/// A block stops the copy at any depth and a shared content keeps its instances: the wrap is
/// copied into the top, the `mid`s stay instances (a boundary of more than one occurrence), and
/// below them the `small` that is a block stays an instance in `mid`.
#[test]
fn copy_stops_at_blocks_and_shared_contents_at_any_depth() {
    let reg = registry();
    let (word, top, _) = deep_design();
    let mut c = ctx_of(&reg, &shared(3), (word, top));
    call(&reg, &mut c, "design.block", json!({"module": "small"})).unwrap();
    steps(&reg, &mut c, &["synth.lower"]);
    let before = bit(&c);
    assert_eq!(live_names(&before), ["small", "mid", "wrap", "top"]);
    let out = call(&reg, &mut c, "synth.inline", json!({})).unwrap();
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
/// copied: `synth.inline` with the boundaries `shared_boundaries` computes.
#[test]
fn an_inout_content_stays_shared_below_the_threshold() {
    use sc_bit::WireMember;
    let mut ir = BitIr::new();
    let pad = ir.add_module("pad");
    let a = ir.add_input(pad, "a", 0).unwrap();
    ir.add_output(pad, "y", 0, a).unwrap();
    let pad_io = ir.add_inout(pad, "io", 0).unwrap();
    ir.add_wire(pad, "io", &[WireMember::Port(pad_io)]).unwrap();
    let inner = ir.add_module("inner");
    let a = ir.add_input(inner, "a", 0).unwrap();
    ir.add_output(inner, "y", 0, a.not()).unwrap();
    let wrap = ir.add_module("wrap");
    let a = ir.add_input(wrap, "a", 0).unwrap();
    let (_, o) = ir.inst(wrap, inner, "n", &[a]).unwrap();
    ir.add_output(wrap, "y", 0, o[0]).unwrap();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    let top_io = ir.add_inout(top, "io", 0).unwrap();
    let (p, po) = ir.inst(top, pad, "p", &[a]).unwrap();
    let (_, wo) = ir.inst(top, wrap, "w", &[a]).unwrap();
    let z = ir.xor(top, po[0], wo[0], None).unwrap();
    ir.add_output(top, "y", 0, z).unwrap();
    ir.add_wire(
        top,
        "io",
        &[
            WireMember::Port(top_io),
            WireMember::InstPin {
                inst: p,
                port: pad_io,
            },
        ],
    )
    .unwrap();
    // The default threshold (1000 gates): the pad and the top are boundaries by their `inout`
    // port alone, the plain `wrap` and `inner` are not.
    let counts = [(pad, 1u64), (inner, 1), (wrap, 1)].into_iter().collect();
    let stop = sc_synth::shared::shared_boundaries(&ir, &[], &counts, 1000);
    assert_eq!(stop, [pad, top]);
    let mut word = WordIr::new();
    let ids: Vec<u32> = ["pad", "inner", "wrap", "top"]
        .into_iter()
        .map(|n| word.add_module(n).unwrap().raw())
        .collect();
    let applied: Vec<u32> = stop.iter().map(|m| ids[m.index()]).collect();
    let reg = registry();
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    knobs.insert("hier.mode".into(), KnobValue::Str("shared".into()));
    c.env.knobs = knobs;
    let mut t = c.db.begin();
    t.set_extension(Arc::new(word)).unwrap();
    t.set_extension(Arc::new(Tops::new(&[ids[3]]).with_applied(&applied)))
        .unwrap();
    t.set_extension(Arc::new(ir)).unwrap();
    let _ = t.commit("setup");
    let out = call(&reg, &mut c, "synth.inline", json!({}))
        .unwrap_or_else(|e| panic!("{e:?} {:?}", c.env.events.take_sorted().0));
    assert_eq!(out["inlined"], true, "{out}");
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
    assert!(matches!(wires[0].members[0], WireMember::Port(_)));
    let WireMember::InstPin { inst, port } = wires[0].members[1] else {
        panic!("{:?}", wires[0].members)
    };
    assert_eq!(out.inst_callee(inst), pad);
    assert_eq!(port, pad_io);
    let rec = c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().copied();
    assert_eq!(rec, Some(sc_synth::CopyMode::Shared));
}

/// `synth.check` after a shared flow compares each content once.
#[test]
fn check_claims_equal_distinct_contents() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(0));
    steps(&reg, &mut c, &["synth.lower", "synth.inline", "synth.map"]);
    let out = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    // `leaf` and `leaf__1` merged: two contents (`leaf`, `top`) for three occurrences. The golden
    // `leaf__1` is compared on its own with the netlist `leaf`: three modules compared.
    assert_eq!(out["contents"], 2, "{out}");
    assert_eq!(out["occurrences"], 3, "{out}");
    assert_eq!(out["modules"], 3, "{out}");
    assert_eq!(out["outputs_different"], 0, "{out}");
    // A flat flow has one content and one occurrence.
    let mut f = ctx(&reg, &[]);
    steps(&reg, &mut f, &["synth.lower", "synth.inline", "synth.map"]);
    let out = call(&reg, &mut f, "synth.check", json!({})).unwrap();
    assert_eq!(
        (out["contents"].as_u64(), out["occurrences"].as_u64()),
        (Some(1), Some(1))
    );
}

/// After `design.uniquify` the copies are modules of their own: a wrong cell in one is found in
/// that copy, and the message names the content, its occurrences and the path of the first.
#[test]
fn a_wrong_cell_in_one_copy_is_named_by_path() {
    use sc_core::id::{InstId, NetId};
    use sc_core::names::NameLookup;
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), reg_design());
    steps(
        &reg,
        &mut c,
        &[
            "synth.lower",
            "synth.inline",
            "synth.map",
            "design.uniquify",
        ],
    );
    // The data pin of the flop in the module of the instance `u1` moves to another net.
    let mut t = c.db.begin();
    let d = t.design();
    let u1 = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .find(|&i| d.name(*d.insts.name.get(i)) == "u1")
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
    use sc_core::names::NameLookup;
    let snap = c.db.snapshot();
    let d = &snap.design;
    let top = d.top.unwrap();
    let mut v: Vec<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == top)
        .map(|i| d.name(*d.insts.name.get(i)).to_owned())
        .collect();
    v.sort();
    v
}

/// The instance paths of a shared flow, after `design.uniquify` and `design.flatten`, are the
/// flat names of the flat flow.
#[test]
fn shared_names_match_flat_after_uniquify() {
    let reg = registry();
    let mut flat = ctx_of(&reg, &[], reg_design());
    steps(
        &reg,
        &mut flat,
        &["synth.lower", "synth.inline", "synth.map"],
    );
    let mut sh = ctx_of(&reg, &shared(0), reg_design());
    steps(
        &reg,
        &mut sh,
        &[
            "synth.lower",
            "synth.inline",
            "synth.map",
            "design.uniquify",
            "design.flatten",
        ],
    );
    let (a, b) = (cell_names(&flat), cell_names(&sh));
    assert!(a.iter().any(|n| n.starts_with("u0/")), "{a:?}");
    assert_eq!(a, b);
}

/// The flow after the mapping works on a shared netlist: `design.uniquify`, `design.flatten`,
/// `floorplan.init`,
/// global placement, `timing.report` and the verilog writer.
#[test]
fn a_shared_netlist_runs_through_the_flow() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), reg_design());
    steps(
        &reg,
        &mut c,
        &[
            "synth.lower",
            "synth.inline",
            "synth.map",
            "design.uniquify",
        ],
    );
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
    let mut c = ctx_of(&reg, &shared(8), two_parents());
    call(&reg, &mut c, "design.block", json!({"module": "blk"})).unwrap();
    steps(&reg, &mut c, &["synth.lower"]);
    assert_eq!(live_names(&bit(&c)), ["small", "mid", "blk", "top"]);
    let regions_before = c.db.snapshot().design.dp_regions.len();
    let out = call(&reg, &mut c, "synth.inline", json!({})).unwrap();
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
    steps(&reg, &mut c, &["synth.map"]);
    let checked = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(checked["contents"], 3, "{checked}");
    assert_eq!(checked["outputs_different"], 0, "{checked}");
}

/// The shared flow gives the same netlist at 1 and 8 threads, with two plans.
#[test]
fn the_shared_flow_is_the_same_at_one_and_eight_threads() {
    let reg = registry();
    // The design, the block it declares (if any) and the knobs.
    type Case<'a> = (
        fn() -> (WordIr, WModuleId),
        Option<&'a str>,
        &'a [(&'a str, KnobValue)],
    );
    let run = |threads: usize, (d, block, set): Case<'_>| {
        sc_kernel::run_at(threads, || {
            let mut c = ctx_of(&reg, set, d());
            if let Some(b) = block {
                call(&reg, &mut c, "design.block", json!({ "module": b })).unwrap();
            }
            steps(&reg, &mut c, &["synth.lower", "synth.inline", "synth.map"]);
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

/// The golden side of a shared lowering keeps both parameter sets of the boundary unspecialised,
/// each with its full gate count, which is the count of the survivor in the implementation.
#[test]
fn the_golden_side_keeps_every_member_unspecialised() {
    use sc_synth::{DatapathKnobs, DontUse, GoldMode, LowerOpts, MatchLib};
    let reg = registry();
    let mut c = ctx(&reg, &shared(0));
    steps(&reg, &mut c, &["synth.lower"]);
    let snap = c.db.snapshot();
    let design = &snap.design;
    let libs = design.libs.as_deref().unwrap();
    let lib = MatchLib::new(libs, &DontUse::none()).unwrap();
    let golden = design.ext::<WordIr>(&sc_word::WORD_GOLDEN).unwrap();
    let opts = LowerOpts::for_golden(
        DatapathKnobs::default(),
        false,
        &lib,
        sc_synth::lower::prove::TreeProof::default(),
    );
    let g = sc_synth::golden_bit(
        golden,
        design,
        (libs, &lib),
        &opts,
        GoldMode::Shared,
        &sc_kernel::Job::default(),
        None,
    )
    .unwrap();
    // Both members are boundaries; the netlist holds only the survivor, with 4 gates.
    for name in ["leaf", "leaf__1"] {
        assert_eq!(gates(&g.bit, name), 4, "golden {name}");
    }
    assert_eq!(gates(design.ext::<BitIr>(&BIT).unwrap(), "leaf"), 4);
}

/// With the rule that no constant crosses a shared port removed (the constants propagated into
/// the boundary as the flat flow does), the netlist's leaf differs from the golden leaf, which
/// keeps its logic: `synth.check` reports it.
#[test]
fn the_rule_that_no_constant_crosses_a_shared_port_is_what_the_check_needs() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(0));
    steps(&reg, &mut c, &["synth.lower"]);
    // The mutation: propagate with no boundary kept.
    let snap = c.db.snapshot();
    let design = &snap.design;
    let mut ir = design.ext::<BitIr>(&BIT).unwrap().clone();
    let word = design.ext::<WordIr>(&sc_word::WORD).unwrap();
    let tops = sc_synth::specialise::tops_in(&ir, word, design.ext::<Tops>(&TOPS));
    sc_synth::specialise::propagate_port_constants(&mut ir, &tops, &[]).unwrap();
    drop(snap);
    let mut t = c.db.begin();
    t.set_extension(Arc::new(ir)).unwrap();
    let _ = t.commit("mutation");
    steps(&reg, &mut c, &["synth.inline", "synth.map"]);
    let e = call(&reg, &mut c, "synth.check", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "CHK0001", "{}", e.message);
    assert!(e.message.contains("module leaf"), "{}", e.message);
}

/// `synth.inline` records what it copied and `synth.check` reads the record: a check in the other
/// `hier.mode` is `SYN1118`, and a lowering again clears the record.
#[test]
fn the_check_reads_the_record_of_the_copy() {
    let reg = registry();
    let mut c = ctx(&reg, &shared(0));
    let copied = |c: &Ctx| c.db.snapshot().design.ext::<Tops>(&TOPS).unwrap().copied();
    steps(&reg, &mut c, &["synth.lower"]);
    assert_eq!(copied(&c), None);
    steps(&reg, &mut c, &["synth.inline", "synth.map"]);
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
    steps(&reg, &mut c, &["synth.lower"]);
    assert_eq!(copied(&c), None);
}

/// `design()` plus `wrap`: two flops `q1` and `q2` on the same input (an equal pair), each read by
/// an output, and one instance `w` of it in `top`. `wrap` has one occurrence, so it is no
/// boundary and `synth.inline` copies it into `top`; `leaf` stays a boundary.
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

/// The whole shared flow with the register correspondence on (the default): the first
/// `synth.remove_unread` merges the equal pair inside `wrap` before `synth.inline` copies `wrap`
/// into `top`. `synth.check` finds the recorded relation at its occurrence in the copy, and the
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
    steps(&reg, &mut c, &["synth.lower"]);
    let first = call(&reg, &mut c, "synth.remove_unread", json!({})).unwrap();
    assert_eq!(first["seq"]["merged"], 1, "{first}");
    let unrecorded = notes(&mut c, "SYN0608");
    steps(&reg, &mut c, &["synth.inline"]);
    call(
        &reg,
        &mut c,
        "synth.remove_unread",
        json!({"flat_only": true}),
    )
    .unwrap();
    steps(&reg, &mut c, &["synth.map"]);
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

/// `mid` and `mid__1` (equal content: an instance `l` of `leaf` or `leaf__1` and `y = l ^ a`),
/// `top` with one instance of each. At threshold 0 the leaves merge, and then the mids.
fn nested_design() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let leaves = [leaf(&mut ir, "leaf"), leaf(&mut ir, "leaf__1")];
    let mut mids = Vec::new();
    for (name, callee) in ["mid", "mid__1"].into_iter().zip(leaves) {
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

/// Two levels of merged members: `mid__1` and the `leaf__1` inside it have no module of their own
/// in the netlist. Each golden member is compared on its own with the survivor its instance
/// names there: `mid__1` with `mid` through the top, `leaf__1` with `leaf` through `mid`.
#[test]
fn a_nested_merge_passes_the_check_and_each_member_is_compared() {
    let reg = registry();
    let mut c = ctx_of(&reg, &shared(0), nested_design());
    steps(&reg, &mut c, &["synth.lower", "synth.inline", "synth.map"]);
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
    steps(&reg, &mut c, &["synth.lower"]);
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
    steps(&reg, &mut c, &["synth.inline", "synth.map"]);
    let e = call(&reg, &mut c, "synth.check", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "CHK0001", "{}", e.message);
    assert!(
        e.message.contains("module pa (the Word IR module pb)"),
        "{}",
        e.message
    );
}
