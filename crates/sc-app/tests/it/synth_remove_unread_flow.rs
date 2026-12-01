//! the stages `lower`, `dce` and `map` of `synthesize` and `synth.check` on a design with a
//! register that nothing reads: the register is removed, the netlist has no flop for it, and
//! `synth.check` passes with the register counted as unread (needs `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;
use std::sync::{Arc, OnceLock};

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValue, KnobValues};
use sc_app::Registry;
use sc_cmd_base::BuildId;
use sc_db::{Db, LibSet, LoadedLib};
use sc_kernel::Ctx;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_word::{Bits, OpKind, OpSpec, Reset, ResetKind, ValueId, WordIr};
use serde_json::{Value, json};

fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

fn file(path: &Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = sc_testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let built = build(&inputs, "test").unwrap();
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(built.library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

fn value(ir: &WordIr, op: sc_word::OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// `q <= d` is read by the output `q`; `spare <= d ^ q` is read by nothing.
fn word_ir() -> WordIr {
    word_ir_with(false)
}

/// With `held`, `spare` is reset to 0 by the input `rst` (active high, asynchronous) and loads
/// 0: it only ever holds its reset value, and nothing reads it.
fn word_ir_with(held: bool) -> WordIr {
    word_ir_opts(held, false)
}

/// As [`word_ir_with`], with the keep flag (`(* keep *)`) on `spare` when `keep_spare`.
fn word_ir_opts(held: bool, keep_spare: bool) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let input = |ir: &mut WordIr, name: &str, width: u32| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width }, None, None)
            .unwrap();
        value(ir, op)
    };
    let clk = input(&mut ir, "clk", 1);
    let d = input(&mut ir, "d", 4);
    let rst = if held { input(&mut ir, "rst", 1) } else { clk };
    let zero = ir
        .add_op(m, OpSpec::Const(&Bits::zero(4)), None, None)
        .unwrap();
    let zero = value(&ir, zero);
    let reg = |ir: &mut WordIr, name: &str, d: ValueId| {
        let reset = (held && name.starts_with("spare")).then_some(Reset {
            kind: ResetKind::Async,
            signal: rst,
            value: zero,
        });
        let op = ir
            .add_op(
                m,
                OpSpec::Reg {
                    name,
                    clk,
                    d,
                    en: None,
                    reset,
                },
                None,
                None,
            )
            .unwrap();
        if keep_spare && name.starts_with("spare") {
            ir.set_op_keep(op, true).unwrap();
        }
        value(ir, op)
    };
    let q = reg(&mut ir, "q[3:0]", d);
    let x = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Xor,
                args: &[d, q],
            },
            None,
            None,
        )
        .unwrap();
    let x = value(&ir, x);
    let x = if held { zero } else { x };
    reg(&mut ir, "spare[3:0]", x);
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
    ir
}

fn ctx(reg: &Registry) -> Ctx {
    ctx_with(reg, word_ir())
}

fn ctx_with(reg: &Registry, ir: WordIr) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // The tests run the self-checks (`run.self_check` is off by default).
    knobs.insert("run.self_check".into(), sc_api::knob::KnobValue::Bool(true));
    // The flow lowers with `hier.mode = shared`: it compares the hierarchy.
    knobs.insert("hier.mode".into(), KnobValue::Str("shared".into()));
    c.env.knobs = knobs;
    let golden = ir.golden();
    let mut t = c.db.begin();
    t.set_libs(sky130().clone()).unwrap();
    t.set_extension(Arc::new(crate::synth_lower::tops_of(&ir)))
        .unwrap();
    t.set_extension(Arc::new(ir)).unwrap();
    t.set_extension(Arc::new(golden)).unwrap();
    let _ = t.commit("setup");
    c
}

fn call(reg: &Registry, c: &mut Ctx, id: &str) -> Result<Value, Diagnostic> {
    crate::synth_check::stage(reg, c, id, json!({}))
}

fn flops(c: &Ctx) -> usize {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    (0..d.insts.len())
        .filter(|&i| match *d.insts.master.get(i) {
            sc_db::MasterRef::LibCell(m) => libs.master(m).name.contains("__df"),
            sc_db::MasterRef::Module(_) => false,
        })
        .count()
}

#[test]
fn the_flow_removes_an_unread_register_and_check_passes() {
    let reg = registry();
    let mut c = ctx(&reg);
    call(&reg, &mut c, "lower").unwrap();
    let out = call(&reg, &mut c, "dce").unwrap();
    assert_eq!(out["registers_removed"], 4, "{out}");
    assert_eq!(out["registers_before"], 8);
    assert_eq!(out["registers_after"], 4);
    assert_eq!(out["modules"], 1);
    call(&reg, &mut c, "map").unwrap();
    assert_eq!(flops(&c), 4, "the netlist has a flop for `q` only");
    let checked = crate::synth_check::proved(
        crate::synth_check::call(&reg, &mut c, "synth.check", json!({})).unwrap(),
    );
    assert_eq!(checked["registers"], 4, "{checked}");
    assert_eq!(checked["unread_registers"], 4, "{checked}");
}

/// A kept register that nothing reads stays through `dce`, the map (with its self-check on) and
/// `synth.check`: the netlist has a flop for it and the check pairs it. The map must not remove
/// it on one side of its own comparison only.
#[test]
fn a_kept_register_that_nothing_reads_stays_and_check_pairs_it() {
    let reg = registry();
    let mut c = ctx_with(&reg, word_ir_opts(false, true));
    call(&reg, &mut c, "lower").unwrap();
    let out = call(&reg, &mut c, "dce").unwrap();
    assert_eq!(out["registers_removed"], 0, "{out}");
    call(&reg, &mut c, "map").unwrap();
    assert_eq!(flops(&c), 8, "the netlist keeps the flops of `spare`");
    let checked = crate::synth_check::proved(
        crate::synth_check::call(&reg, &mut c, "synth.check", json!({})).unwrap(),
    );
    assert_eq!(checked["registers"], 8, "{checked}");
    assert_eq!(checked["unread_registers"], 0, "{checked}");
}

#[test]
fn without_the_removal_the_netlist_keeps_it_and_check_pairs_it() {
    let reg = registry();
    let mut c = ctx(&reg);
    call(&reg, &mut c, "lower").unwrap();
    call(&reg, &mut c, "map").unwrap();
    assert_eq!(flops(&c), 8);
    let checked = crate::synth_check::proved(
        crate::synth_check::call(&reg, &mut c, "synth.check", json!({})).unwrap(),
    );
    assert_eq!(checked["registers"], 8, "{checked}");
    assert_eq!(checked["unread_registers"], 0, "{checked}");
}

#[test]
fn check_runs_no_hold_step_with_the_knob_off_whatever_equiv_resets_says() {
    let reg = registry();
    let mut c = ctx_with(&reg, word_ir_with(true));
    c.env
        .knobs
        .insert("synth.seq_constprop".into(), KnobValue::Bool(false));
    // The register correspondence would find `spare` too; it has its own knob.
    c.env
        .knobs
        .insert("synth.scorr".into(), KnobValue::Bool(false));
    c.env.knobs.insert(
        "equiv.resets".into(),
        KnobValue::Map([("rst".to_owned(), "high".to_owned())].into()),
    );
    c.env.knobs.insert(
        "equiv.clock".into(),
        KnobValue::List(vec!["clk".into(), "posedge".into()]),
    );
    call(&reg, &mut c, "lower").unwrap();
    // The knob is off: the pass removes `spare` as unread and notes nothing about holds.
    let out = call(&reg, &mut c, "dce").unwrap();
    assert_eq!(out["registers_removed"], 4, "{out}");
    call(&reg, &mut c, "map").unwrap();
    assert_eq!(flops(&c), 4);
    // `spare` only holds its reset value and the netlist lacks it, so a hold step would claim
    // it. With the knob off the step does not run: it is an unread register, as before.
    let checked = crate::synth_check::proved(
        crate::synth_check::call(&reg, &mut c, "synth.check", json!({})).unwrap(),
    );
    assert_eq!(checked["held_registers"], 0, "{checked}");
    assert_eq!(checked["unread_registers"], 4, "{checked}");
    assert!(
        c.env
            .events
            .take_sorted()
            .0
            .into_iter()
            .all(|(_, _, d)| d.code().as_str() != "SYN0536"),
        "no hold note"
    );
}

#[test]
fn check_proves_the_held_registers_with_the_knob_at_its_default() {
    let reg = registry();
    let mut c = ctx_with(&reg, word_ir_with(true));
    c.env.knobs.insert(
        "equiv.resets".into(),
        KnobValue::Map([("rst".to_owned(), "high".to_owned())].into()),
    );
    c.env.knobs.insert(
        "equiv.clock".into(),
        KnobValue::List(vec!["clk".into(), "posedge".into()]),
    );
    call(&reg, &mut c, "lower").unwrap();
    call(&reg, &mut c, "dce").unwrap();
    call(&reg, &mut c, "map").unwrap();
    assert_eq!(flops(&c), 4);
    let _ = c.env.events.take_sorted();
    let checked = crate::synth_check::proved(
        crate::synth_check::call(&reg, &mut c, "synth.check", json!({})).unwrap(),
    );
    assert_eq!(checked["held_registers"], 4, "{checked}");
    let notes: Vec<_> = c
        .env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .filter(|d| d.code().as_str() == "SYN0536")
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].message.contains("module top: 4 registers"),
        "{}",
        notes[0].message
    );
}

/// `q <= d` is read by the output `q`. `spare` has the enable `en`, loads 1 and is set to 1 by
/// the input `rst` (active high, asynchronous): it only ever holds 1 and nothing reads it. As a
/// mux in front of `d` the step `en ? 1 : q` is `X` for the three-valued hold step, so only a
/// flop that keeps its enable shows the register as held.
fn word_ir_enabled_hold() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let input = |ir: &mut WordIr, name: &str, width: u32| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width }, None, None)
            .unwrap();
        value(ir, op)
    };
    let clk = input(&mut ir, "clk", 1);
    let d = input(&mut ir, "d", 4);
    let rst = input(&mut ir, "rst", 1);
    let en = input(&mut ir, "en", 1);
    let one = ir
        .add_op(
            m,
            OpSpec::Const(&Bits::from_words(4, &[0xF]).unwrap()),
            None,
            None,
        )
        .unwrap();
    let one = value(&ir, one);
    let reg = |ir: &mut WordIr, name: &str, d: ValueId, reset: Option<Reset>| {
        let op = ir
            .add_op(
                m,
                OpSpec::Reg {
                    name,
                    clk,
                    d,
                    en: Some(en),
                    reset,
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    };
    let q = reg(&mut ir, "q[3:0]", d, None);
    let reset = Reset {
        kind: ResetKind::Async,
        signal: rst,
        value: one,
    };
    let spare = reg(&mut ir, "spare[3:0]", one, Some(reset));
    for (name, value) in [("q", q), ("s", spare)] {
        ir.add_op(m, OpSpec::Output { name, value }, None, None)
            .unwrap();
    }
    ir
}

/// With clock gating on, the lowering keeps the enable on the flop, so the hold step of
/// The stage `dce` proves `spare` held where the check (which lowered with the enable as
/// a mux) did not: the netlist lacks a register that the check could not account for.
#[test]
fn check_accounts_for_a_register_that_only_a_kept_enable_shows_as_held() {
    let reg = registry();
    let mut c = ctx_with(&reg, word_ir_enabled_hold());
    c.env
        .knobs
        .insert("synth.clock_gating.enable".into(), KnobValue::Bool(true));
    c.env.knobs.insert(
        "equiv.resets".into(),
        KnobValue::Map([("rst".to_owned(), "high".to_owned())].into()),
    );
    c.env.knobs.insert(
        "equiv.clock".into(),
        KnobValue::List(vec!["clk".into(), "posedge".into()]),
    );
    // The register correspondence would find `spare` too, from the mux form; here the hold
    // step is the one that has to.
    c.env
        .knobs
        .insert("synth.scorr".into(), KnobValue::Bool(false));
    call(&reg, &mut c, "lower").unwrap();
    let _ = crate::synth_check::emitted(&mut c);
    let out = call(&reg, &mut c, "dce").unwrap();
    assert_eq!(out["registers_removed"], 4, "{out}");
    assert_eq!(out["registers_held"], 4, "{out}");
    // Without the golden side the proved holds cannot be recorded for sign-off: one note says so.
    let unrecorded: Vec<_> = crate::synth_check::emitted(&mut c)
        .into_iter()
        .filter(|d| d.code().as_str() == "SYN0608")
        .map(|d| d.message)
        .collect();
    assert_eq!(
        unrecorded,
        ["4 register facts are not recorded for sign-off: `synth.scorr` is off"]
    );
    call(&reg, &mut c, "map").unwrap();
    assert_eq!(out["registers_removed"], 4, "{out}");
    let checked = crate::synth_check::proved(
        crate::synth_check::call(&reg, &mut c, "synth.check", json!({})).unwrap(),
    );
    assert_eq!(checked["registers"], 4, "{checked}");
    assert_eq!(checked["held_registers"], 4, "{checked}");
}
