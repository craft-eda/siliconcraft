//! The register controls that `ff_extract` finds in the data of a register.
//!
//! Each test builds a Word IR and takes the controls through the pass runner, as
//! `elaborate` does: the runner compares every register of the result by its next state
//! with the Word IR before the pass, so a rewrite that changes the next state of a register fails
//! here. The test then reads the register shapes of the result and lowers it, self-checked
//! against the result as the stage `lower` does.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    reason = "tests; c, e, q, x are the roles of the nets, and the counts are small"
)]

use std::sync::{Arc, OnceLock};

use craft_api::diag::{Diagnostic, Severity};
use craft_bit::{BitIr, Lit, SeqInfo, SetReset};
use craft_db::{Db, DpRegionTable, LibSet, LoadedLib};
use craft_kernel::{Env, Job};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta, run_pass};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::lower::check::self_check;
use sc_synth::{
    ControlCounts, ControlFault, DontUse, FfExtract, Known, LowerOpts, Lowered, MatchLib,
    ProofBudget, WordRefinement, WordSubject, ff_extract, has_unknown, lower, registers_of,
    take_controls_among, take_controls_with,
};

use crate::common;

use common::fixture::libs_with_a_sync_reset_flop;
use craft_word::{
    Bits, OpId, OpKind, OpSpec, Reset, ResetKind, ValueId, VerifyOptions, WModuleId, WordIr, verify,
};

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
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
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(build(&inputs, "test").unwrap().library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

fn match_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| MatchLib::new(sky130(), &DontUse::none()).unwrap())
}

fn regions() -> DpRegionTable {
    let mut db = Db::new();
    let mut t = db.begin();
    t.add_dp_region("r0");
    let _ = t.commit("regions");
    db.snapshot().design.dp_regions.clone()
}

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    value(ir, op)
}

fn output(ir: &mut WordIr, m: WModuleId, name: &str, v: ValueId) {
    ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
        .unwrap();
}

fn konst(ir: &mut WordIr, m: WModuleId, width: u32, v: u64) -> ValueId {
    let bits = Bits::from_u64(width, v).unwrap();
    let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
    value(ir, op)
}

fn mux(ir: &mut WordIr, m: WModuleId, sel: ValueId, t: ValueId, f: ValueId) -> ValueId {
    let op = ir.add_op(m, OpSpec::Mux { sel, t, f }, None, None).unwrap();
    value(ir, op)
}

fn extract(ir: &mut WordIr, m: WModuleId, a: ValueId, low: u32, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Extract { a, low, width }, None, None)
        .unwrap();
    value(ir, op)
}

fn icmp_eq(ir: &mut WordIr, m: WModuleId, a: ValueId, b: ValueId) -> ValueId {
    let op = ir
        .add_op(
            m,
            OpSpec::Icmp {
                pred: craft_word::Pred::Eq,
                a,
                b,
            },
            None,
            None,
        )
        .unwrap();
    value(ir, op)
}

/// A register whose data `next(q)` may read its own output `q`.
#[allow(
    clippy::too_many_arguments,
    reason = "one argument per part of a register"
)]
fn fed_reg(
    ir: &mut WordIr,
    m: WModuleId,
    name: &str,
    clk: ValueId,
    width: u32,
    en: Option<ValueId>,
    reset: Option<Reset>,
    next: impl FnOnce(&mut WordIr, ValueId) -> ValueId,
) -> ValueId {
    let seed = konst(ir, m, width, 0);
    let op = ir
        .add_op(
            m,
            OpSpec::Reg {
                name,
                clk,
                d: seed,
                en,
                reset,
            },
            None,
            None,
        )
        .unwrap();
    let q = value(ir, op);
    let d = next(ir, q);
    ir.set_arg(op, 1, d).unwrap();
    q
}

/// The controls of the register with output `q`: data, enable and reset.
struct Shape {
    d: ValueId,
    en: Option<ValueId>,
    reset: Option<(ResetKind, ValueId, ValueId)>,
}

fn shape(ir: &WordIr, q: ValueId) -> Shape {
    let op = ir.value_op(q);
    let s = ir.reg_shape(op).unwrap();
    let a = ir.op_args(op);
    let mut at = 2;
    let en = s.enable.then(|| {
        at = 3;
        a[2]
    });
    Shape {
        d: a[1],
        en,
        reset: s.reset.map(|k| (k, a[at], a[at + 1])),
    }
}

/// `v` is `not x`.
fn is_not(ir: &WordIr, v: ValueId, x: ValueId) -> bool {
    let op = ir.value_op(v);
    ir.op_kind(op) == OpKind::Not && ir.op_args(op) == [x]
}

/// `v` is the AND of `want`, in that order.
fn is_and(ir: &WordIr, v: ValueId, want: &[ValueId]) -> bool {
    let op = ir.value_op(v);
    ir.op_kind(op) == OpKind::And && ir.op_args(op) == want
}

fn env() -> Env {
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "controls".into();
    env.seed = 1;
    env
}

fn subject(ir: &WordIr) -> WordSubject {
    WordSubject {
        ir: ir.clone(),
        regions: regions(),
        onehot_conflicts: 1000,
    }
}

/// Takes the controls through the runner, lowers the result, self-checks the lowering and
/// legalizes the flops for `lib` (`legalize_dff`: the controls that no usable flop carries go
/// into the data).
fn take_on(ir: &WordIr, lib: &MatchLib) -> (WordIr, ControlCounts, Lowered) {
    let mut s = subject(ir);
    let mut pass = FfExtract::default();
    run_pass(&mut env(), &mut pass, &mut s, &WordRefinement).unwrap_or_else(|d| panic!("{d:#?}"));
    let out = s.ir;
    let table = regions();
    let report = verify(&out, &table, &VerifyOptions::structural(1000));
    let errs: Vec<_> = report
        .diags
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    assert!(errs.is_empty(), "{errs:#?}");
    let mut l = lower(&out, sky130(), lib, &LowerOpts::default()).unwrap();
    assert_eq!(craft_bit::verify(&l.bit, &table).diags, []);
    let found = self_check(&out, &l, 8, 7).unwrap();
    assert!(found.is_empty(), "{found:#?}");
    l.bit = crate::legalize_dff::legalized(std::mem::take(&mut l.bit), sc_synth::carriers(lib));
    (out, pass.counts, l)
}

/// [`take_on`] with sky130, which has an enable flop and no synchronous reset flop.
fn take(ir: &WordIr) -> (WordIr, ControlCounts, Lowered) {
    take_on(ir, match_lib())
}

/// sky130 with `dfbbp_1` turned into a flop with an enable and a synchronous reset (no set).
fn reset_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    static S: OnceLock<LibSet> = OnceLock::new();
    M.get_or_init(|| {
        let set = S.get_or_init(|| libs_with_a_sync_reset_flop(false));
        MatchLib::new(set, &DontUse::none()).unwrap()
    })
}

fn flop(l: &Lowered, q: ValueId, k: usize) -> SeqInfo {
    let lit = l.map.get(q).unwrap()[k];
    l.bit.seq_info(l.bit.seq_of(lit.node()).unwrap())
}

fn lit(l: &Lowered, v: ValueId) -> Lit {
    l.map.get(v).unwrap()[0]
}

fn fanins(bit: &BitIr, l: Lit) -> [Lit; 2] {
    let mut f = bit.fanins(l.node());
    f.sort();
    f
}

#[test]
fn a_hold_in_either_phase_is_the_enable() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (c, x) = (input(&mut ir, m, "c", 1), input(&mut ir, m, "x", 2));
    let on = fed_reg(&mut ir, m, "on[1:0]", clk, 2, None, None, |ir, q| {
        mux(ir, m, c, x, q)
    });
    let off = fed_reg(&mut ir, m, "off[1:0]", clk, 2, None, None, |ir, q| {
        mux(ir, m, c, q, x)
    });
    output(&mut ir, m, "on", on);
    output(&mut ir, m, "off", off);
    let (out, counts, l) = take(&ir);
    let s = shape(&out, on);
    assert_eq!((s.d, s.en, s.reset.is_none()), (x, Some(c), true));
    // The hold multiplexers that nothing reads any more are gone.
    assert!(out.ops_of(m).iter().all(|o| out.op_kind(*o) != OpKind::Mux));
    let s = shape(&out, off);
    assert_eq!(s.d, x);
    assert!(is_not(&out, s.en.unwrap(), c));
    assert_eq!(
        counts,
        ControlCounts {
            registers: 2,
            holds: 2,
            resets: 0,
            resets_under_enable: 0,
            bits: 4,
            unproven: 0,
            folded: 0,
            fold_unproven: 0,
            hold_arms: 0,
            onehot_holds: 0,
            nested_holds: 0,
        }
    );
    for k in 0..2 {
        assert_eq!(flop(&l, on, k).en, Some(lit(&l, c)));
        assert_eq!(flop(&l, off, k).en, Some(lit(&l, c).not()));
        assert_eq!(flop(&l, on, k).data, l.map.get(x).unwrap()[k]);
    }
}

/// A second run of the pass (the stage `lower` after `sroa`) takes the registers that the first
/// run did not see and leaves the others as they are: a register that kept its multiplexers as
/// data would otherwise raise its note again.
#[test]
fn registers_that_an_earlier_run_saw_are_left_as_they_are() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (c, x) = (input(&mut ir, m, "c", 1), input(&mut ir, m, "x", 2));
    let seen = fed_reg(&mut ir, m, "seen[1:0]", clk, 2, None, None, |ir, q| {
        mux(ir, m, c, x, q)
    });
    let made = fed_reg(&mut ir, m, "made[1:0]", clk, 2, None, None, |ir, q| {
        mux(ir, m, c, x, q)
    });
    output(&mut ir, m, "seen", seen);
    output(&mut ir, m, "made", made);
    let known: Known = [("top".to_owned(), "seen[1:0]".to_owned())].into();
    assert!(has_unknown(&ir, &known));
    assert!(!has_unknown(&ir, &registers_of(&ir)));
    let t = take_controls_among(
        &ir,
        ProofBudget::DEFAULT,
        &Job::default(),
        ControlFault::None,
        Some(&known),
    )
    .unwrap();
    assert_eq!(t.counts.registers, 1);
    assert_eq!(shape(&t.ir, seen).en, None);
    assert_eq!(shape(&t.ir, made).en, Some(c));
}

#[test]
fn nested_holds_and_an_enable_of_the_register_are_one_conjunction() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (c1, c2, e, x) = (
        input(&mut ir, m, "c1", 1),
        input(&mut ir, m, "c2", 1),
        input(&mut ir, m, "e", 1),
        input(&mut ir, m, "x", 1),
    );
    // c1 ? (c2 ? x : q) : q loads when c1 and c2.
    let nested = fed_reg(&mut ir, m, "nested", clk, 1, None, None, |ir, q| {
        let inner = mux(ir, m, c2, x, q);
        mux(ir, m, c1, inner, q)
    });
    // c1 ? q : (c2 ? x : q) loads when !c1 and c2.
    let mixed = fed_reg(&mut ir, m, "mixed", clk, 1, None, None, |ir, q| {
        let inner = mux(ir, m, c2, x, q);
        mux(ir, m, c1, q, inner)
    });
    // The register's own enable comes first.
    let both = fed_reg(&mut ir, m, "both", clk, 1, Some(e), None, |ir, q| {
        mux(ir, m, c1, x, q)
    });
    for (n, v) in [("nested", nested), ("mixed", mixed), ("both", both)] {
        output(&mut ir, m, n, v);
    }
    let (out, counts, l) = take(&ir);
    let s = shape(&out, nested);
    assert!(s.d == x && is_and(&out, s.en.unwrap(), &[c1, c2]));
    let s = shape(&out, mixed);
    let en = out.op_args(out.value_op(s.en.unwrap()));
    assert!(s.d == x && is_not(&out, en[0], c1) && en[1] == c2);
    let s = shape(&out, both);
    assert!(s.d == x && is_and(&out, s.en.unwrap(), &[e, c1]));
    assert_eq!((counts.registers, counts.holds), (3, 5));
    let want = {
        let mut w = [lit(&l, c1).not(), lit(&l, c2)];
        w.sort();
        w
    };
    assert_eq!(fanins(&l.bit, flop(&l, mixed, 0).en.unwrap()), want);
}

#[test]
fn an_arm_that_is_part_of_the_register_or_another_value_stays_data() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (c, x, y) = (
        input(&mut ir, m, "c", 1),
        input(&mut ir, m, "x", 2),
        input(&mut ir, m, "y", 2),
    );
    // An extract of the register at other bits is another value: the hold stays data.
    let part = fed_reg(&mut ir, m, "part[3:0]", clk, 4, None, None, |ir, q| {
        let s = extract(ir, m, q, 2, 2);
        let low = mux(ir, m, c, x, s);
        nary(ir, m, OpKind::Concat, &[y, low])
    });
    let other = fed_reg(&mut ir, m, "other[1:0]", clk, 2, None, None, |ir, _| {
        mux(ir, m, c, x, y)
    });
    // Both arms the register: no load to take out.
    let same = fed_reg(&mut ir, m, "same[1:0]", clk, 2, None, None, |ir, q| {
        mux(ir, m, c, q, q)
    });
    for (n, v) in [("part", part), ("other", other), ("same", same)] {
        output(&mut ir, m, n, v);
    }
    let (out, counts, _) = take(&ir);
    assert_eq!(counts, ControlCounts::default());
    for q in [part, other, same] {
        let s = shape(&out, q);
        assert!(s.en.is_none() && s.reset.is_none());
    }
}

#[test]
fn a_reset_outside_the_holds_wins_over_the_enable() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (r, e, x) = (
        input(&mut ir, m, "r", 1),
        input(&mut ir, m, "e", 1),
        input(&mut ir, m, "x", 2),
    );
    let five = konst(&mut ir, m, 2, 0b10);
    // if (r) q <= 2; else if (e) q <= x;
    let high = fed_reg(&mut ir, m, "high[1:0]", clk, 2, None, None, |ir, q| {
        let hold = mux(ir, m, e, x, q);
        mux(ir, m, r, five, hold)
    });
    // if (!r) ... else q <= 2: the reset is active low.
    let low = fed_reg(&mut ir, m, "low[1:0]", clk, 2, None, None, |ir, q| {
        let hold = mux(ir, m, e, x, q);
        mux(ir, m, r, hold, five)
    });
    output(&mut ir, m, "high", high);
    output(&mut ir, m, "low", low);
    let (out, counts, l) = take_on(&ir, reset_lib());
    let s = shape(&out, high);
    assert_eq!((s.d, s.en), (x, Some(e)));
    assert_eq!(s.reset, Some((ResetKind::Sync, r, five)));
    let s = shape(&out, low);
    let (kind, sig, val) = s.reset.unwrap();
    assert!(kind == ResetKind::Sync && is_not(&out, sig, r) && val == five);
    assert_eq!((counts.resets, counts.resets_under_enable), (2, 0));
    // Bit 0 of the value is 0: the reset flop carries it. Bit 1 is 1, and the library has no
    // flop with a synchronous set: that bit goes into the data, and its reset opens the enable.
    assert_eq!(
        flop(&l, high, 0).sync_ctrl,
        Some((lit(&l, r), SetReset::Reset))
    );
    assert_eq!(flop(&l, high, 0).en, Some(lit(&l, e)));
    let b1 = flop(&l, high, 1);
    assert_eq!(b1.sync_ctrl, None);
    let mut want = [lit(&l, e).not(), lit(&l, r).not()];
    want.sort();
    assert!(b1.en.unwrap().is_compl());
    assert_eq!(fanins(&l.bit, b1.en.unwrap()), want);
}

#[test]
fn a_reset_inside_the_holds_acts_under_the_enable() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (r, e, c, x) = (
        input(&mut ir, m, "r", 1),
        input(&mut ir, m, "e", 1),
        input(&mut ir, m, "c", 1),
        input(&mut ir, m, "x", 1),
    );
    let zero = konst(&mut ir, m, 1, 0);
    // if (e) begin if (r) q <= 0; else q <= x; end
    let under = fed_reg(&mut ir, m, "under", clk, 1, None, None, |ir, q| {
        let load = mux(ir, m, r, zero, x);
        mux(ir, m, e, load, q)
    });
    // A hold below that reset stays data: taking it would gate the reset too.
    let deeper = fed_reg(&mut ir, m, "deeper", clk, 1, None, None, |ir, q| {
        let hold = mux(ir, m, c, x, q);
        let load = mux(ir, m, r, zero, hold);
        mux(ir, m, e, load, q)
    });
    // The register's own enable counts as a hold above the reset.
    let own = fed_reg(&mut ir, m, "own", clk, 1, Some(e), None, |ir, _| {
        mux(ir, m, r, zero, x)
    });
    for (n, v) in [("under", under), ("deeper", deeper), ("own", own)] {
        output(&mut ir, m, n, v);
    }
    let (out, counts, l) = take_on(&ir, reset_lib());
    let s = shape(&out, under);
    assert_eq!((s.d, s.en), (x, Some(e)));
    assert_eq!(s.reset, Some((ResetKind::SyncEn, r, zero)));
    let s = shape(&out, deeper);
    assert_eq!(
        (s.en, s.reset),
        (Some(e), Some((ResetKind::SyncEn, r, zero)))
    );
    assert_eq!(out.op_kind(out.value_op(s.d)), OpKind::Mux);
    let s = shape(&out, own);
    assert_eq!((s.d, s.en), (x, Some(e)));
    assert_eq!(s.reset, Some((ResetKind::SyncEn, r, zero)));
    assert_eq!((counts.resets, counts.resets_under_enable), (0, 3));
    // In the Bit IR the reset under the enable is the synchronous control `r & e`.
    let f = flop(&l, under, 0);
    let (ctl, kind) = f.sync_ctrl.unwrap();
    assert_eq!(kind, SetReset::Reset);
    let mut want = [lit(&l, r), lit(&l, e)];
    want.sort();
    assert!(!ctl.is_compl());
    assert_eq!(fanins(&l.bit, ctl), want);
}

#[test]
fn an_asynchronous_register_takes_its_holds_but_no_second_reset() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (a, r, c, x) = (
        input(&mut ir, m, "a", 1),
        input(&mut ir, m, "r", 1),
        input(&mut ir, m, "c", 1),
        input(&mut ir, m, "x", 1),
    );
    let zero = konst(&mut ir, m, 1, 0);
    let areset = || {
        Some(Reset {
            kind: ResetKind::Async,
            signal: a,
            value: zero,
        })
    };
    let held = fed_reg(&mut ir, m, "held", clk, 1, None, areset(), |ir, q| {
        mux(ir, m, c, x, q)
    });
    let branch = fed_reg(&mut ir, m, "branch", clk, 1, None, areset(), |ir, q| {
        let hold = mux(ir, m, c, x, q);
        mux(ir, m, r, zero, hold)
    });
    output(&mut ir, m, "held", held);
    output(&mut ir, m, "branch", branch);
    let (out, counts, _) = take(&ir);
    let s = shape(&out, held);
    assert_eq!((s.d, s.en), (x, Some(c)));
    assert_eq!(s.reset, Some((ResetKind::Async, a, zero)));
    let s = shape(&out, branch);
    assert!(s.en.is_none());
    assert_eq!(s.reset, Some((ResetKind::Async, a, zero)));
    assert_eq!(counts.registers, 1);
}

/// The pass with its enable in the wrong phase: it loads while the select is 0.
struct Wrong;

impl Pass<WordSubject> for Wrong {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        PassMeta::new("wrong", "a test pass", IrKind::Word).with_check(CheckKind::Output {
            by: OutputBy::Simulate {
                patterns: "synth.self_check_patterns",
            },
        })
    }

    fn run(
        &mut self,
        s: &mut WordSubject,
        _env: &mut Env,
    ) -> Result<(), craft_api::diag::Diagnostic> {
        let (mut out, _) = ff_extract(&s.ir)?;
        let m = out.modules()[0];
        let reg = out
            .ops_of(m)
            .into_iter()
            .find(|o| out.op_kind(*o) == OpKind::Reg)
            .unwrap();
        let a = out.op_args(reg);
        let not = out.add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Not,
                args: &[a[2]],
            },
            None,
            None,
        )?;
        out.set_reg_controls(reg, a[1], Some(value(&out, not)), None)?;
        s.ir = out;
        Ok(())
    }
}

#[test]
fn a_wrong_rewrite_is_found_by_the_check_against_the_input() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (c, x) = (input(&mut ir, m, "c", 1), input(&mut ir, m, "x", 1));
    let q = fed_reg(&mut ir, m, "q", clk, 1, None, None, |ir, q| {
        mux(ir, m, c, x, q)
    });
    output(&mut ir, m, "q", q);
    let mut s = subject(&ir);
    let e = run_pass(&mut env(), &mut Wrong, &mut s, &WordRefinement).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0002");
    assert!(
        e.message.contains("next state of word.reg \"q\""),
        "{}",
        e.message
    );
    // The runner leaves the subject as it was.
    assert!(s.ir.content_eq(&ir));
}

/// A register `q <= case (s) 0: x; 1: q; 2: y; 3: z` of a 2-bit selector: the merge of the paths
/// is one `onehot_mux` over the hits of the four values, with the register output as the entry
/// of the second path.
fn case_hold(
    ir: &mut WordIr,
    m: WModuleId,
    clk: ValueId,
    s: ValueId,
    data: [ValueId; 3],
) -> ValueId {
    let mut hits = Vec::new();
    for k in 0..4u64 {
        let c = konst(ir, m, 2, k);
        hits.push(icmp_eq(ir, m, s, c));
    }
    fed_reg(ir, m, "q[3:0]", clk, 4, None, None, |ir, q| {
        hits.reverse();
        let sel = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &hits,
                },
                None,
                None,
            )
            .unwrap();
        let sel = value(ir, sel);
        let entries = [data[0], q, data[1], data[2]];
        let op = ir
            .add_op(
                m,
                OpSpec::OnehotMux {
                    sel,
                    data: &entries,
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    })
}

#[test]
fn a_hold_entry_of_a_onehot_mux_is_the_enable() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let s = input(&mut ir, m, "s", 2);
    let data = [
        input(&mut ir, m, "x", 4),
        input(&mut ir, m, "y", 4),
        input(&mut ir, m, "z", 4),
    ];
    let q = case_hold(&mut ir, m, clk, s, data);
    output(&mut ir, m, "q", q);
    let (out, counts, _) = take(&ir);
    assert_eq!(
        (counts.onehot_holds, counts.holds, counts.registers),
        (1, 1, 1)
    );
    // The register loads where the hit of the hold path is clear, and its data is the
    // `onehot_mux` of the other three paths.
    let sh = shape(&out, q);
    assert!(sh.en.is_some());
    let d = out.value_op(sh.d);
    assert_eq!(out.op_kind(d), OpKind::OnehotMux);
    assert_eq!(out.op_args(d)[1..], data);
}

#[test]
fn a_hold_entry_of_a_select_that_is_not_proved_exclusive_stays() {
    // The raw conditions of a `unique`: two of them can hold together, and the value is then
    // `undef`, which the split would turn into the register. It stays; the fault splits it.
    let build = || {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let clk = input(&mut ir, m, "clk", 1);
        let (a, b, c) = (
            input(&mut ir, m, "a", 1),
            input(&mut ir, m, "b", 1),
            input(&mut ir, m, "c", 1),
        );
        let (x, y) = (input(&mut ir, m, "x", 4), input(&mut ir, m, "y", 4));
        let q = fed_reg(&mut ir, m, "q[3:0]", clk, 4, None, None, |ir, q| {
            let sel = ir
                .add_op(
                    m,
                    OpSpec::Nary {
                        kind: OpKind::Concat,
                        args: &[c, b, a],
                    },
                    None,
                    None,
                )
                .unwrap();
            let sel = value(ir, sel);
            let op = ir
                .add_op(
                    m,
                    OpSpec::OnehotMux {
                        sel,
                        data: &[x, q, y],
                    },
                    None,
                    None,
                )
                .unwrap();
            value(ir, op)
        });
        output(&mut ir, m, "q", q);
        (ir, q)
    };
    let (ir, q) = build();
    let (out, counts, _) = take(&ir);
    assert_eq!((counts.onehot_holds, counts.holds), (0, 0));
    assert!(shape(&out, q).en.is_none());
    let mut s = subject(&ir);
    let mut pass = FfExtract {
        fault: ControlFault::OnehotUnproved,
        ..FfExtract::default()
    };
    // The split of an unproved select fixes the `undef` of two bits set together: the run-time
    // check of the split, which compares the `undef` bits too, finds it, where the check of the
    // runner (a refinement) would let it pass.
    let e = run_pass(&mut env(), &mut pass, &mut s, &WordRefinement).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0137");
    assert!(
        e.message.contains("next state of register"),
        "{}",
        e.message
    );
    assert!(s.ir.content_eq(&ir));
}

#[test]
fn the_residual_select_of_a_split_with_entries_left_stays_a_proved_decode() {
    // Four paths of a 2-bit selector, the hold among them: three entries are left, and the
    // select of them must still be exclusive and total, or the verifier would only assume it
    // one-hot (WRD0110) and the facts of `width_reduce` would be lost.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let s = input(&mut ir, m, "s", 2);
    let data = [
        input(&mut ir, m, "x", 4),
        input(&mut ir, m, "y", 4),
        input(&mut ir, m, "z", 4),
    ];
    let q = case_hold(&mut ir, m, clk, s, data);
    output(&mut ir, m, "q", q);
    let (out, counts, _) = take(&ir);
    assert_eq!(counts.onehot_holds, 1);
    let d = out.value_op(shape(&out, q).d);
    assert_eq!(out.op_kind(d), OpKind::OnehotMux);
    let sel = out.op_args(d)[0];
    let decode = craft_word::select_decode_under(&out, sel, &[]);
    assert!(decode.exclusive && decode.total, "{decode:?}");
}

/// `SplitMix64`.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The enumeration and the SAT proof agree (in [`exact`]) that the controls of register `q`
/// taken from `ir` into `out` are exact, and both find its enable in the wrong phase.
fn both_methods_agree(ir: &WordIr, out: &WordIr, q: ValueId) {
    assert_eq!(exact(ir, out).unwrap(), []);
    let op = out.value_op(q);
    let s = shape(out, q);
    let (Some(e), true) = (s.en, out.op_args(op) != ir.op_args(op)) else {
        return;
    };
    let mut bad = out.clone();
    let not = bad
        .add_op(
            bad.op_module(op),
            OpSpec::Nary {
                kind: OpKind::Not,
                args: &[e],
            },
            None,
            None,
        )
        .unwrap();
    let reset = s.reset.map(|(kind, signal, value)| Reset {
        kind,
        signal,
        value,
    });
    bad.set_reg_controls(op, s.d, Some(value(&bad, not)), reset)
        .unwrap();
    assert_eq!(exact(ir, &bad).unwrap_err().code().as_str(), "SYN0114");
}

#[test]
fn random_chains_of_holds_and_branches_keep_the_next_state() {
    // Chains of holds, constant branches and other multiplexers in random order and phase,
    // on registers with and without an enable and a reset of each kind. The self-check
    // against the input decides; the counts show that each kind of step was taken.
    let mut total = ControlCounts::default();
    for seed in 0..300u64 {
        let mut rng = Rng(seed);
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let clk = input(&mut ir, m, "clk", 1);
        // Widths on both sides of the bound of the hold splits (four bits).
        let w = 1 + u32::try_from(rng.below(5)).unwrap();
        // Selects of one bit, of a comparison of three bits and of an AND of two inputs.
        let mut sels = Vec::new();
        for i in 0..4 {
            let s = match rng.below(3) {
                0 => input(&mut ir, m, &format!("s{i}"), 1),
                1 => {
                    let a = input(&mut ir, m, &format!("a{i}"), 3);
                    let k = konst(&mut ir, m, 3, rng.below(8));
                    icmp_eq(&mut ir, m, a, k)
                }
                _ => {
                    let a = input(&mut ir, m, &format!("b{i}"), 1);
                    let b = input(&mut ir, m, &format!("c{i}"), 1);
                    let op = ir
                        .add_op(
                            m,
                            OpSpec::Nary {
                                kind: OpKind::And,
                                args: &[a, b],
                            },
                            None,
                            None,
                        )
                        .unwrap();
                    value(&ir, op)
                }
            };
            sels.push(s);
        }
        let data: Vec<ValueId> = (0..2)
            .map(|i| input(&mut ir, m, &format!("x{i}"), w))
            .collect();
        let consts: Vec<ValueId> = (0..2)
            .map(|i| konst(&mut ir, m, w, (seed + i) % (1 << w)))
            .collect();
        let en = (rng.below(3) == 0).then_some(sels[3]);
        let reset = match rng.below(4) {
            0 => Some(ResetKind::Sync),
            1 => Some(ResetKind::Async),
            2 if en.is_some() => Some(ResetKind::SyncEn),
            _ => None,
        }
        .map(|kind| Reset {
            kind,
            signal: sels[2],
            value: consts[0],
        });
        let depth = 1 + rng.below(4);
        let mut picks = Vec::new();
        for _ in 0..depth {
            picks.push((rng.below(5), rng.below(2) == 0, rng.below(4) as usize));
        }
        let name = if w == 1 {
            "q".to_owned()
        } else {
            format!("q[{}:0]", w - 1)
        };
        let q = fed_reg(&mut ir, m, &name, clk, w, en, reset, |ir, q| {
            let mut d = data[0];
            for (kind, flip, s) in picks.iter().rev() {
                let s = sels[*s];
                let (a, b) = match kind {
                    0 | 1 => (d, q),
                    2 | 3 => (consts[1], d),
                    _ => (data[1], d),
                };
                d = if *flip {
                    mux(ir, m, s, b, a)
                } else {
                    mux(ir, m, s, a, b)
                };
            }
            d
        });
        output(&mut ir, m, "q", q);
        let (out, c, _) = take(&ir);
        // The check of the holds compares the next state run by run and so covers the
        // controls as well; the check of the controls alone cannot follow a removed hold.
        assert_eq!(exact_holds(&ir, &out).unwrap(), 0, "seed {seed}");
        // A split of a `mux` of two holds changes the data, which the check of the controls
        // alone does not follow either; the check of the holds above covers it.
        if c.folded == 0 && c.onehot_holds == 0 {
            both_methods_agree(&ir, &out, q);
        }
        total.onehot_holds += c.onehot_holds;
        total.folded += c.folded;
        total.registers += c.registers;
        total.holds += c.holds;
        total.resets += c.resets;
        total.resets_under_enable += c.resets_under_enable;
    }
    assert!(total.holds > 100, "{total:?}");
    assert!(total.resets > 20, "{total:?}");
    assert!(total.resets_under_enable > 20, "{total:?}");
    assert!(total.folded > 0, "{total:?}");
    assert!(total.onehot_holds > 0, "{total:?}");
}

#[test]
fn a_control_stays_on_the_flop_only_where_a_flop_can_carry_it() {
    // Every control is taken into the Word IR. sky130 has a flop with an enable pin and no
    // asynchronous control, and no flop with an enable and an asynchronous reset or with a
    // synchronous control: the lowering keeps what a flop can carry and puts the rest into the
    // data, and the self-check of the lowering holds either way.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (a, r, e, x) = (
        input(&mut ir, m, "a", 1),
        input(&mut ir, m, "r", 1),
        input(&mut ir, m, "e", 1),
        input(&mut ir, m, "x", 1),
    );
    let zero = konst(&mut ir, m, 1, 0);
    let one = konst(&mut ir, m, 1, 1);
    let areset = Reset {
        kind: ResetKind::Async,
        signal: a,
        value: zero,
    };
    let held = fed_reg(&mut ir, m, "held", clk, 1, None, None, |ir, q| {
        mux(ir, m, e, x, q)
    });
    let asy = fed_reg(&mut ir, m, "asy", clk, 1, None, Some(areset), |ir, q| {
        mux(ir, m, e, x, q)
    });
    // The reset over a hold is taken, so the hold below it is reachable.
    let over = fed_reg(&mut ir, m, "over", clk, 1, None, None, |ir, q| {
        let hold = mux(ir, m, e, x, q);
        mux(ir, m, r, zero, hold)
    });
    // A reset alone, and a reset under the enable, stay data; the hold above is taken.
    let alone = fed_reg(&mut ir, m, "alone", clk, 1, None, None, |ir, _| {
        mux(ir, m, r, zero, x)
    });
    let under = fed_reg(&mut ir, m, "under", clk, 1, None, None, |ir, q| {
        let load = mux(ir, m, r, zero, x);
        mux(ir, m, e, load, q)
    });
    let set = fed_reg(&mut ir, m, "set", clk, 1, None, None, |ir, _| {
        mux(ir, m, r, one, x)
    });
    for (n, v) in [
        ("held", held),
        ("asy", asy),
        ("over", over),
        ("alone", alone),
        ("under", under),
        ("set", set),
    ] {
        output(&mut ir, m, n, v);
    }
    let (out, counts, l) = take(&ir);
    assert_eq!(
        (counts.registers, counts.resets, counts.resets_under_enable),
        (6, 3, 1)
    );
    assert_eq!(shape(&out, asy).en, Some(e));
    assert_eq!(flop(&l, held, 0).en, Some(lit(&l, e)));
    // The enable of the register with an asynchronous reset is a multiplexer in the data.
    assert_eq!(flop(&l, asy, 0).en, None);
    // A reset that wins over a kept enable opens it: `e | r`, and is logic on the data.
    let f = flop(&l, over, 0);
    assert_eq!(f.sync_ctrl, None);
    let mut want = [lit(&l, e).not(), lit(&l, r).not()];
    want.sort();
    assert_eq!(fanins(&l.bit, f.en.unwrap()), want);
    assert_eq!(flop(&l, alone, 0).sync_ctrl, None);
    let f = flop(&l, under, 0);
    assert_eq!((f.en, f.sync_ctrl), (Some(lit(&l, e)), None));
    // A library with a synchronous reset flop carries the resets, and not the set.
    let (_, _, l) = take_on(&ir, reset_lib());
    assert_eq!(
        flop(&l, alone, 0).sync_ctrl,
        Some((lit(&l, r), SetReset::Reset))
    );
    let (g, kind) = flop(&l, under, 0).sync_ctrl.unwrap();
    assert_eq!(kind, SetReset::Reset);
    let mut want = [lit(&l, r), lit(&l, e)];
    want.sort();
    assert_eq!(fanins(&l.bit, g), want);
    assert_eq!(flop(&l, set, 0).sync_ctrl, None);
    assert_eq!(flop(&l, asy, 0).en, None);
}

#[test]
fn a_reset_under_the_enable_to_a_value_builds_no_and() {
    // The reset value is not a constant, so the reset goes into the data under the enable and
    // `r & e` is not built.
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i2\n  %2 = input \"e\" : i1\n  %3 = input \"r\" : i1\n  %4 = input \"v\" : i2\n  %5 = reg \"q[1:0]\" %0, %1 en %2 rst sync_en %3, %4 : i2\n  output \"q\" %5\n}\n";
    let mut sink = craft_word::text::Detached::default();
    let (ir, _) = craft_word::text::parse_with(text, "t.word", &mut sink)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let mut l = lower(&ir, sky130(), reset_lib(), &LowerOpts::default()).unwrap();
    assert_eq!(self_check(&ir, &l, 8, 7).unwrap(), []);
    l.bit =
        crate::legalize_dff::legalized(std::mem::take(&mut l.bit), sc_synth::carriers(reset_lib()));
    let m = l.bit.modules()[0];
    let ins: Vec<Lit> = ["e", "r"]
        .iter()
        .map(|n| {
            l.bit
                .ports_of(m)
                .into_iter()
                .map(|p| l.bit.port_info(p))
                .find(|i| l.bit.str(i.name) == *n)
                .map(|i| Lit::from_raw(i.driver))
                .unwrap()
        })
        .collect();
    let mut want = [ins[0], ins[1]];
    want.sort();
    let ands = l
        .bit
        .nodes_of(m)
        .into_iter()
        .filter(|n| l.bit.node_kind(*n) == craft_bit::NodeKind::And)
        .filter(|n| {
            let mut f = l.bit.fanins(*n);
            f.sort();
            f == want
        })
        .count();
    assert_eq!(ands, 0);
    let q = flop_of(&l, m);
    assert_eq!((q.en, q.sync_ctrl), (Some(ins[0]), None));
}

fn flop_of(l: &Lowered, m: craft_bit::BModuleId) -> SeqInfo {
    let n = l
        .bit
        .nodes_of(m)
        .into_iter()
        .find(|n| l.bit.seq_of(*n).is_some())
        .unwrap();
    l.bit.seq_info(l.bit.seq_of(n).unwrap())
}

/// A register with an enable `e` and a reset that is 1 for one value of a 32-bit counter,
/// written in the priority `under` gives (the reset under the enable or over it).
fn rare_reset(under: bool) -> (WordIr, ValueId, ValueId, ValueId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (e, x, cnt) = (
        input(&mut ir, m, "e", 1),
        input(&mut ir, m, "x", 4),
        input(&mut ir, m, "cnt", 32),
    );
    let all = konst(&mut ir, m, 32, 0xFFFF_FFFF);
    let r = icmp_eq(&mut ir, m, cnt, all);
    let zero = konst(&mut ir, m, 4, 0);
    let q = fed_reg(&mut ir, m, "q[3:0]", clk, 4, None, None, |ir, q| {
        if under {
            let load = mux(ir, m, r, zero, x);
            mux(ir, m, e, load, q)
        } else {
            let hold = mux(ir, m, e, x, q);
            mux(ir, m, r, zero, hold)
        }
    });
    output(&mut ir, m, "q", q);
    (ir, q, e, r)
}

#[test]
fn a_rare_reset_keeps_its_priority() {
    // The reset is 1 for one value in 2^32: random patterns almost never see it, the exact
    // check of the pass sees every value of the selects.
    for (under, kind) in [(true, ResetKind::SyncEn), (false, ResetKind::Sync)] {
        let (ir, q, e, r) = rare_reset(under);
        let (out, _) = ff_extract(&ir).unwrap();
        let s = shape(&out, q);
        assert_eq!(s.en, Some(e));
        assert_eq!(s.reset.map(|x| (x.0, x.1)), Some((kind, r)));
    }
}

#[test]
fn the_exact_check_finds_a_swapped_priority() {
    // The rewrite of the rare reset with the two priorities swapped: the exact check names the
    // register and the select values where the arms differ.
    let (ir, q, e, r) = rare_reset(true);
    let (mut out, _) = ff_extract(&ir).unwrap();
    assert!(exact(&ir, &out).is_ok());
    let op = out.value_op(q);
    let s = shape(&out, q);
    let (_, sig, val) = s.reset.unwrap();
    out.set_reg_controls(
        op,
        s.d,
        Some(e),
        Some(Reset {
            kind: ResetKind::Sync,
            signal: sig,
            value: val,
        }),
    )
    .unwrap();
    let err = exact(&ir, &out).unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0114");
    assert!(
        err.message.contains("register \"q[3:0]\"") && err.message.contains(&format!("{r}=1")),
        "{}",
        err.message
    );
    // An enable in the wrong phase is found too.
    let (mut out, _) = ff_extract(&ir).unwrap();
    let not = out
        .add_op(
            out.modules()[0],
            OpSpec::Nary {
                kind: OpKind::Not,
                args: &[e],
            },
            None,
            None,
        )
        .unwrap();
    let s = shape(&out, q);
    let (kind, sig, val) = s.reset.unwrap();
    out.set_reg_controls(
        op,
        s.d,
        Some(value(&out, not)),
        Some(Reset {
            kind,
            signal: sig,
            value: val,
        }),
    )
    .unwrap();
    assert_eq!(exact(&ir, &out).unwrap_err().code().as_str(), "SYN0114");
}

/// The exact check of the controls with the budget of `elaborate`.
/// The SAT proof is checked against it on every call: the same check with the proof for every
/// register must give the same verdict and code.
fn exact(before: &WordIr, after: &WordIr) -> Result<Vec<sc_synth::Unproven>, Diagnostic> {
    let job = Job::default();
    let found = sc_synth::verify_controls(before, after, ProofBudget::DEFAULT, &job);
    let sat = ProofBudget {
        enumerate: 0,
        ..ProofBudget::DEFAULT
    };
    match (&found, sc_synth::verify_controls(before, after, sat, &job)) {
        (Ok(a), Ok(b)) => assert_eq!(*a, b),
        (Err(a), Err(b)) => {
            assert_eq!(a.code(), b.code(), "{}\n{}", a.message, b.message);
            assert_eq!(
                a.message.split(": ").nth(1),
                b.message.split(": ").nth(1),
                "the register differs"
            );
        }
        (a, b) => panic!("the enumeration and the proof disagree: {a:?} {b:?}"),
    }
    found
}

/// A register `q[1:0]` behind twenty nested holds on the selects `s0` to `s19`, more than
/// [`sc_synth::ENUMERATE_SELECTS`]: the check proves it with SAT.
fn twenty_holds() -> (WordIr, ValueId, ValueId, Vec<ValueId>) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let x = input(&mut ir, m, "x", 2);
    let sels: Vec<ValueId> = (0..20)
        .map(|i| input(&mut ir, m, &format!("s{i}"), 1))
        .collect();
    let q = fed_reg(&mut ir, m, "q[1:0]", clk, 2, None, None, |ir, q| {
        let mut d = x;
        for s in sels.iter().rev() {
            d = mux(ir, m, *s, d, q);
        }
        d
    });
    output(&mut ir, m, "q", q);
    (ir, q, x, sels)
}

#[test]
fn twenty_nested_holds_are_taken_and_proved() {
    let (ir, q, x, sels) = twenty_holds();
    assert!(sels.len() > sc_synth::ENUMERATE_SELECTS);
    let (out, counts, _) = take(&ir);
    assert_eq!(
        (counts.registers, counts.holds, counts.unproven),
        (1, 20, 0)
    );
    let s = shape(&out, q);
    assert_eq!(s.d, x);
    assert!(is_and(&out, s.en.unwrap(), &sels));
    assert_eq!(exact(&ir, &out).unwrap(), []);
    let t = take_controls_with(&ir, ProofBudget::DEFAULT, &Job::default()).unwrap();
    assert!(t.notes.is_empty(), "{:#?}", t.notes);
}

#[test]
fn the_proof_finds_a_wrong_enable_over_twenty_selects() {
    let (ir, q, _, sels) = twenty_holds();
    let (out, _) = ff_extract(&ir).unwrap();
    let m = out.modules()[0];
    let op = out.value_op(q);
    let d = shape(&out, q).d;
    // The enable with its last term negated: it differs only where s0 to s18 are 1.
    let plant = |args: &[ValueId], negate: bool| {
        let mut out = out.clone();
        let mut args = args.to_vec();
        if negate {
            let not = out
                .add_op(
                    m,
                    OpSpec::Nary {
                        kind: OpKind::Not,
                        args: &[sels[19]],
                    },
                    None,
                    None,
                )
                .unwrap();
            *args.last_mut().unwrap() = value(&out, not);
        }
        let and = out
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::And,
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        out.set_reg_controls(op, d, Some(value(&out, and)), None)
            .unwrap();
        out
    };
    let err = exact(&ir, &plant(&sels, true)).unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0114");
    assert!(
        err.message.contains("register \"q[1:0]\"")
            && err.message.contains(&format!("{}=1", sels[0]))
            && err.message.contains(&format!("{}=1", sels[18])),
        "{}",
        err.message
    );
    // The enable without its last term: it loads where the last hold keeps the register.
    let err = exact(&ir, &plant(&sels[..19], false)).unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0114");
    assert!(
        err.message.contains("register \"q[1:0]\""),
        "{}",
        err.message
    );
}

#[test]
fn the_proof_finds_a_swapped_reset_priority_over_thirteen_selects() {
    // A reset that wins over twelve holds: the swap to a reset under the enable differs where
    // the reset is 1 and a hold keeps the register.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (r, x) = (input(&mut ir, m, "r", 1), input(&mut ir, m, "x", 2));
    let zero = konst(&mut ir, m, 2, 0);
    let sels: Vec<ValueId> = (0..12)
        .map(|i| input(&mut ir, m, &format!("s{i}"), 1))
        .collect();
    let q = fed_reg(&mut ir, m, "q[1:0]", clk, 2, None, None, |ir, q| {
        let mut d = x;
        for s in sels.iter().rev() {
            d = mux(ir, m, *s, d, q);
        }
        mux(ir, m, r, zero, d)
    });
    output(&mut ir, m, "q", q);
    let (out, counts, _) = take(&ir);
    assert_eq!((counts.holds, counts.resets), (12, 1));
    assert_eq!(exact(&ir, &out).unwrap(), []);
    let op = out.value_op(q);
    let s = shape(&out, q);
    let (kind, signal, value) = s.reset.unwrap();
    assert_eq!((kind, signal), (ResetKind::Sync, r));
    let mut bad = out.clone();
    bad.set_reg_controls(
        op,
        s.d,
        s.en,
        Some(Reset {
            kind: ResetKind::SyncEn,
            signal,
            value,
        }),
    )
    .unwrap();
    let err = exact(&ir, &bad).unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0114");
    assert!(
        err.message.contains("register \"q[1:0]\"") && err.message.contains(&format!("{r}=1")),
        "{}",
        err.message
    );
}

#[test]
fn the_texts_give_the_bounds_of_the_check() {
    let b = ProofBudget::DEFAULT;
    let info = sc_synth::CODES
        .iter()
        .find(|c| c.code.as_str() == "SYN0115")
        .unwrap();
    for want in [
        format!("at most {} multiplexers", b.ops),
        format!("at most {} conflicts", b.conflicts),
        format!("more than {} selects", b.enumerate),
    ] {
        assert!(info.explanation.contains(&want), "{want}");
    }
}

#[test]
fn a_register_whose_check_does_not_finish_keeps_its_multiplexers() {
    let (ir, q, _, _) = twenty_holds();
    let op = ir.value_op(q);
    for (budget, why) in [
        (
            ProofBudget {
                conflicts: 0,
                ..ProofBudget::DEFAULT
            },
            "its proof did not finish within 0 conflicts",
        ),
        (
            ProofBudget {
                ops: 5,
                ..ProofBudget::DEFAULT
            },
            "it reads more than 5 multiplexers and control ops",
        ),
    ] {
        let t = take_controls_with(&ir, budget, &Job::default()).unwrap();
        assert_eq!(
            t.counts,
            ControlCounts {
                unproven: 1,
                ..ControlCounts::default()
            }
        );
        // The register and the ops are as they were.
        assert_eq!(t.ir.op_args(op), ir.op_args(op));
        assert_eq!(t.ir.op_attr(op), ir.op_attr(op));
        let m = ir.modules()[0];
        assert_eq!(t.ir.ops_of(m), ir.ops_of(m));
        assert_eq!(exact(&ir, &t.ir).unwrap(), []);
        let [note] = t.notes.as_slice() else {
            panic!("{:#?}", t.notes)
        };
        assert_eq!(note.code().as_str(), "SYN0115");
        assert_eq!(note.severity(), Severity::Note);
        assert!(
            note.message.contains("module top: register \"q[1:0]\"")
                && note.message.contains("over 20 selects")
                && note.message.ends_with(why),
            "{}",
            note.message
        );
    }
}

#[test]
fn an_asynchronous_register_keeps_its_enable_bit_by_bit() {
    // A library with an enable flop that has a clear and another that has a preset, and none
    // with both: every bit of a register reset to 0b10 keeps its enable on the flop.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (a, e, x) = (
        input(&mut ir, m, "a", 1),
        input(&mut ir, m, "e", 1),
        input(&mut ir, m, "x", 2),
    );
    let two = konst(&mut ir, m, 2, 0b10);
    let reset = Reset {
        kind: ResetKind::Async,
        signal: a,
        value: two,
    };
    let q = fed_reg(&mut ir, m, "q[1:0]", clk, 2, Some(e), Some(reset), |_, _| x);
    output(&mut ir, m, "q", q);
    let carriers = sc_synth::Carriers::new(vec![
        sc_synth::FlopKind {
            enable: true,
            clear: true,
            ..sc_synth::FlopKind::default()
        },
        sc_synth::FlopKind {
            enable: true,
            preset: true,
            ..sc_synth::FlopKind::default()
        },
    ]);
    let mut l = lower(&ir, sky130(), match_lib(), &LowerOpts::default()).unwrap();
    assert_eq!(self_check(&ir, &l, 8, 7).unwrap(), []);
    l.bit = crate::legalize_dff::legalized(std::mem::take(&mut l.bit), carriers);
    for k in 0..2 {
        assert_eq!(flop(&l, q, k).en, Some(lit(&l, e)), "bit {k}");
    }
}

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Nary { kind, args }, None, None)
        .unwrap();
    value(ir, op)
}

/// A memory of two rows of two bits, written as the frontend writes a FIFO with an unpacked
/// memory: `if (c) mem_n[wp] = x;` and `mem_q <= mem_n` under the load `c`, with a clear
/// `clr` and an asynchronous reset. Each row is `mux(g, mux(wp == i, x, q_i), q_i)`; the
/// register data is `mux(clr | !mux(c, 0, 1), mux(clr, 0, concat(rows)), concat(q_1, q_0))`.
/// With `implied`, the row guard `g` is the load `c`; otherwise it is another input `c2`.
struct Rows {
    ir: WordIr,
    q: ValueId,
    /// `mux(clr, 0, concat(rows))`.
    inner: ValueId,
    /// The data of the register.
    d: ValueId,
}

fn rows(implied: bool) -> Rows {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (a, clr, c, c2, wp, x) = (
        input(&mut ir, m, "a", 1),
        input(&mut ir, m, "clr", 1),
        input(&mut ir, m, "c", 1),
        input(&mut ir, m, "c2", 1),
        input(&mut ir, m, "wp", 1),
        input(&mut ir, m, "x", 2),
    );
    let zero = konst(&mut ir, m, 4, 0);
    let reset = Reset {
        kind: ResetKind::Async,
        signal: a,
        value: zero,
    };
    let g = if implied { c } else { c2 };
    let mut parts = (ValueId::new(0), ValueId::new(0));
    let q = fed_reg(&mut ir, m, "q[3:0]", clk, 4, None, Some(reset), |ir, q| {
        let mut rows = Vec::new();
        let mut held = Vec::new();
        for i in 0..2u32 {
            let qi = extract(ir, m, q, 2 * i, 2);
            let k = konst(ir, m, 1, u64::from(i));
            let e = icmp_eq(ir, m, wp, k);
            let w = mux(ir, m, e, x, qi);
            rows.push(mux(ir, m, g, w, qi));
            held.push(extract(ir, m, q, 2 * i, 2));
        }
        rows.reverse();
        held.reverse();
        let mem_n = nary(ir, m, OpKind::Concat, &rows);
        let q_cat = nary(ir, m, OpKind::Concat, &held);
        let (k0, k1) = (konst(ir, m, 1, 0), konst(ir, m, 1, 1));
        let gate = mux(ir, m, c, k0, k1);
        let load = nary(ir, m, OpKind::Not, &[gate]);
        let en = nary(ir, m, OpKind::Or, &[clr, load]);
        let z = konst(ir, m, 4, 0);
        let inner = mux(ir, m, clr, z, mem_n);
        parts = (inner, mux(ir, m, en, inner, q_cat));
        parts.1
    });
    output(&mut ir, m, "q", q);
    Rows {
        ir,
        q,
        inner: parts.0,
        d: parts.1,
    }
}

/// [`sc_synth::verify_holds`] with the enumeration and with the SAT proof for every register:
/// both must give the same verdict and code.
fn exact_holds(before: &WordIr, after: &WordIr) -> Result<usize, Diagnostic> {
    let job = Job::default();
    let found = sc_synth::verify_holds(before, after, ProofBudget::DEFAULT, &job);
    let sat = ProofBudget {
        enumerate: 0,
        ..ProofBudget::DEFAULT
    };
    match (&found, sc_synth::verify_holds(before, after, sat, &job)) {
        (Ok(a), Ok(b)) => assert_eq!(*a, b),
        (Err(a), Err(b)) => assert_eq!(a.code(), b.code(), "{}\n{}", a.message, b.message),
        (a, b) => panic!("the enumeration and the proof disagree: {a:?} {b:?}"),
    }
    found
}

#[test]
fn a_hold_that_the_rows_already_make_is_removed() {
    let r = rows(true);
    let (out, counts, _) = take(&r.ir);
    let s = shape(&out, r.q);
    // The outer hold is gone; the clear and the row writes stay as data.
    assert_eq!(s.d, r.inner);
    assert_eq!(s.en, None);
    assert!(matches!(s.reset, Some((ResetKind::Async, _, _))));
    assert_eq!((counts.folded, counts.fold_unproven), (1, 0));
    assert!(!out.is_alive(out.value_op(r.d)));
    assert_eq!(exact_holds(&r.ir, &out).unwrap(), 0);
    // The SAT proof inside the pass removes it as well.
    let sat = ProofBudget {
        enumerate: 0,
        ..ProofBudget::DEFAULT
    };
    let t = take_controls_with(&r.ir, sat, &Job::default()).unwrap();
    assert_eq!(shape(&t.ir, r.q).d, r.inner);
    assert_eq!(t.counts.folded, 1);
}

#[test]
fn a_hold_whose_rows_write_under_another_guard_stays() {
    // The rows write under `c2`, which the load `c` does not imply: with `c` 0, `c2` 1 and
    // `wp == i` the rows load `x`, so the outer hold is needed.
    let r = rows(false);
    let (out, counts, _) = take(&r.ir);
    let op = r.ir.value_op(r.q);
    assert_eq!(out.op_args(op), r.ir.op_args(op));
    assert_eq!(shape(&out, r.q).d, r.d);
    assert_eq!((counts.folded, counts.fold_unproven), (0, 0));
    // The SAT proof finds the difference too.
    let sat = ProofBudget {
        enumerate: 0,
        ..ProofBudget::DEFAULT
    };
    let t = take_controls_with(&r.ir, sat, &Job::default()).unwrap();
    assert_eq!(shape(&t.ir, r.q).d, r.d);
    assert_eq!((t.counts.folded, t.counts.fold_unproven), (0, 0));
}

/// Where the rows of a register `q[3:0]` hold `q` when the load `c` is 0.
#[derive(Clone, Copy, Debug)]
enum Misplaced {
    /// Row 1 holds `q[1:0]` and row 0 holds `q[3:2]`.
    Swapped,
    /// Row 0 holds `q[2:1]`.
    Shifted,
    /// Both rows hold `q[1:0]`.
    Twice,
}

/// A register `q[3:0]` with the data `mux(c, concat(row1, row0), concat(q[3:2], q[1:0]))`, each
/// row `mux(c, mux(wp == i, x, s_i), s_i)` with `s_i` the extract of `q` that `how` names.
fn misplaced_rows(how: Misplaced) -> (WordIr, ValueId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (c, wp, x) = (
        input(&mut ir, m, "c", 1),
        input(&mut ir, m, "wp", 1),
        input(&mut ir, m, "x", 2),
    );
    // The low bit of the extract that row 0 and row 1 hold.
    let lows = match how {
        Misplaced::Swapped => [2, 0],
        Misplaced::Shifted => [1, 2],
        Misplaced::Twice => [0, 0],
    };
    let q = fed_reg(&mut ir, m, "q[3:0]", clk, 4, None, None, |ir, q| {
        let mut rows = Vec::new();
        for i in (0..2u32).rev() {
            let s = extract(ir, m, q, lows[i as usize], 2);
            let k = konst(ir, m, 1, u64::from(i));
            let e = icmp_eq(ir, m, wp, k);
            let w = mux(ir, m, e, x, s);
            rows.push(mux(ir, m, c, w, s));
        }
        let mem = nary(ir, m, OpKind::Concat, &rows);
        let held = [extract(ir, m, q, 2, 2), extract(ir, m, q, 0, 2)];
        let q_cat = nary(ir, m, OpKind::Concat, &held);
        mux(ir, m, c, mem, q_cat)
    });
    output(&mut ir, m, "q", q);
    (ir, q)
}

#[test]
fn a_hold_whose_rows_hold_other_bits_of_the_register_stays() {
    // With the load `c` 0 the rows give bits of `q` at other positions than their own, so
    // the hold is needed: the proof must compare the bit positions of `q`, not only the value.
    for how in [Misplaced::Swapped, Misplaced::Shifted, Misplaced::Twice] {
        let (ir, q) = misplaced_rows(how);
        for enumerate in [ProofBudget::DEFAULT.enumerate, 0] {
            let budget = ProofBudget {
                enumerate,
                ..ProofBudget::DEFAULT
            };
            let t = take_controls_with(&ir, budget, &Job::default()).unwrap();
            assert_eq!(
                (t.counts.folded, t.counts.fold_unproven),
                (0, 0),
                "{how:?} enumerate {enumerate}"
            );
            // The hold multiplexer stays the data of the register.
            let op = ir.value_op(q);
            assert_eq!(
                t.ir.op_args(op),
                ir.op_args(op),
                "{how:?} enumerate {enumerate}"
            );
            assert_eq!(exact_holds(&ir, &t.ir).unwrap(), 0, "{how:?}");
        }
    }
}

/// A register `q[3:0]` with the enable `c` (taken from a hold of the data when `hold`) whose
/// data is the rows of [`rows`] without the clear, written under `c` (`implied`) or `c2`.
fn enabled_rows(implied: bool, hold: bool, reset: Option<ResetKind>) -> (WordIr, ValueId, ValueId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (c, c2, wp, x, r) = (
        input(&mut ir, m, "c", 1),
        input(&mut ir, m, "c2", 1),
        input(&mut ir, m, "wp", 1),
        input(&mut ir, m, "x", 2),
        input(&mut ir, m, "r", 1),
    );
    let zero = konst(&mut ir, m, 4, 0);
    let reset = reset.map(|kind| Reset {
        kind,
        signal: r,
        value: zero,
    });
    let g = if implied { c } else { c2 };
    let mut mem = ValueId::new(0);
    let en = (!hold).then_some(c);
    let q = fed_reg(&mut ir, m, "q[3:0]", clk, 4, en, reset, |ir, q| {
        let mut rows = Vec::new();
        for i in (0..2u32).rev() {
            let qi = extract(ir, m, q, 2 * i, 2);
            let k = konst(ir, m, 1, u64::from(i));
            let e = icmp_eq(ir, m, wp, k);
            let w = mux(ir, m, e, x, qi);
            rows.push(mux(ir, m, g, w, qi));
        }
        mem = nary(ir, m, OpKind::Concat, &rows);
        if hold { mux(ir, m, c, mem, q) } else { mem }
    });
    output(&mut ir, m, "q", q);
    (ir, q, mem)
}

#[test]
fn an_enable_that_the_rows_already_make_is_dropped() {
    for hold in [false, true] {
        for reset in [None, Some(ResetKind::Sync), Some(ResetKind::Async)] {
            let (ir, q, mem) = enabled_rows(true, hold, reset);
            let (out, counts, _) = take(&ir);
            let s = shape(&out, q);
            assert_eq!((s.d, s.en), (mem, None), "hold {hold} reset {reset:?}");
            assert_eq!(s.reset.map(|r| r.0), reset);
            assert_eq!(counts.folded, 1);
            // A hold of the data is taken as the enable first, then dropped.
            assert_eq!(counts.holds, u32::from(hold));
            assert_eq!(exact_holds(&ir, &out).unwrap(), 0);
        }
    }
}

#[test]
fn an_enable_stays_where_the_rows_do_not_hold_or_a_reset_acts_under_it() {
    // The rows write under `c2`: the enable `c` is needed.
    let (ir, q, mem) = enabled_rows(false, false, None);
    let (out, counts, _) = take(&ir);
    let s = shape(&out, q);
    assert_eq!((s.d, s.en.is_some()), (mem, true));
    assert_eq!(counts.folded, 0);
    // A reset under the enable acts only while the enable is 1: the enable stays.
    let (ir, q, mem) = enabled_rows(true, false, Some(ResetKind::SyncEn));
    let (out, counts, _) = take(&ir);
    let s = shape(&out, q);
    assert_eq!((s.d, s.en.is_some()), (mem, true));
    assert_eq!(counts.folded, 0);
}

/// The pass that replaces the data of the register of [`rows`] by its inner value without a
/// proof, so it drops the outer hold.
struct DropHold(ValueId);

impl Pass<WordSubject> for DropHold {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        PassMeta::new("drop_hold", "a test pass", IrKind::Word).with_check(CheckKind::Output {
            by: OutputBy::Simulate {
                patterns: "synth.self_check_patterns",
            },
        })
    }

    fn run(&mut self, s: &mut WordSubject, _env: &mut Env) -> Result<(), Diagnostic> {
        let m = s.ir.modules()[0];
        let reg =
            s.ir.ops_of(m)
                .into_iter()
                .find(|o| s.ir.op_kind(*o) == OpKind::Reg)
                .unwrap();
        let a = s.ir.op_args(reg);
        s.ir.set_reg_controls(
            reg,
            self.0,
            None,
            Some(Reset {
                kind: ResetKind::Async,
                signal: a[2],
                value: a[3],
            }),
        )
    }
}

#[test]
fn the_exact_check_finds_a_hold_removed_that_was_needed() {
    let r = rows(false);
    let mut s = subject(&r.ir);
    DropHold(r.inner).run(&mut s, &mut env()).unwrap();
    let err = exact_holds(&r.ir, &s.ir).unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0117");
    assert!(
        err.message
            .contains("module top: the redundant holds removed from register \"q[3:0]\"")
            && err.message.contains("bits 0 to 1 with"),
        "{}",
        err.message
    );
    // The same removal where the rows hold is exact.
    let r = rows(true);
    let mut s = subject(&r.ir);
    DropHold(r.inner).run(&mut s, &mut env()).unwrap();
    assert_eq!(exact_holds(&r.ir, &s.ir).unwrap(), 0);
    // The runner's check against the input finds the wrong one too.
    let r = rows(false);
    let mut s = subject(&r.ir);
    let e = run_pass(&mut env(), &mut DropHold(r.inner), &mut s, &WordRefinement).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0002");
}

#[test]
fn a_hold_whose_proof_does_not_finish_stays() {
    let r = rows(true);
    let budget = ProofBudget {
        ops: 3,
        ..ProofBudget::DEFAULT
    };
    let t = take_controls_with(&r.ir, budget, &Job::default()).unwrap();
    assert_eq!(shape(&t.ir, r.q).d, r.d);
    assert_eq!((t.counts.folded, t.counts.fold_unproven), (0, 1));
    let [note] = t.notes.as_slice() else {
        panic!("{:#?}", t.notes)
    };
    assert_eq!(note.code().as_str(), "SYN0118");
    assert_eq!(note.severity(), Severity::Note);
    assert!(
        note.message
            .contains("module top: register \"q[3:0]\" keeps a hold")
            && note
                .message
                .ends_with("it reads more than 3 multiplexers and control ops"),
        "{}",
        note.message
    );
    let budget = ProofBudget {
        enumerate: 0,
        conflicts: 0,
        ..ProofBudget::DEFAULT
    };
    let t = take_controls_with(&r.ir, budget, &Job::default()).unwrap();
    assert_eq!(shape(&t.ir, r.q).d, r.d);
    let [note] = t.notes.as_slice() else {
        panic!("{:#?}", t.notes)
    };
    assert!(
        note.message
            .ends_with("its proof did not finish within 0 conflicts"),
        "{}",
        note.message
    );
}
// ----- hold arms that are the register through extract and concat -----

/// How the data of a row is written around the hold `mux(hit_k, wdata, row_k)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    /// The hold alone.
    Plain,
    /// A second hold around it: `mux(en, mux(hit_k, wdata, row_k), row_k)`.
    Nested,
    /// Behind a synchronous reset to a constant: `mux(rst, 0, hold)`.
    ResetHigh,
    /// Behind an active-low synchronous reset: `mux(rst_n, hold, 0)`.
    ResetLow,
}

/// A memory as the frontend makes it: one register `mem[k][7:0]` for each row, and every row
/// holds through the `concat` of all rows: `mux(hit_k, wdata, extract(concat(rows), 8k, 8))`.
struct RowMem {
    ir: WordIr,
    m: WModuleId,
    hits: Vec<ValueId>,
}

/// `arm(k)` is the row that row `k` reads as itself (`k` for a correct memory).
fn row_registers(rows: u32, style: Style, arm: impl Fn(u32) -> u32) -> RowMem {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let bits = (rows - 1).bit_width().max(1);
    let addr = input(&mut ir, m, "addr", bits);
    let wdata = input(&mut ir, m, "wdata", 8);
    let (en, rst) = (input(&mut ir, m, "en", 1), input(&mut ir, m, "rst", 1));
    let seed = konst(&mut ir, m, 8, 0);
    let zero = konst(&mut ir, m, 8, 0);
    let regs: Vec<OpId> = (0..rows)
        .map(|k| {
            ir.add_op(
                m,
                OpSpec::Reg {
                    name: &format!("mem[{k}][7:0]"),
                    clk,
                    d: seed,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap()
        })
        .collect();
    let qs: Vec<ValueId> = regs.iter().rev().map(|r| value(&ir, *r)).collect();
    let all = nary(&mut ir, m, OpKind::Concat, &qs);
    let mut hits = Vec::new();
    for (k, r) in (0..rows).zip(&regs) {
        let c = konst(&mut ir, m, bits, u64::from(k));
        let hit = icmp_eq(&mut ir, m, addr, c);
        let held = extract(&mut ir, m, all, 8 * arm(k), 8);
        let inner = mux(&mut ir, m, hit, wdata, held);
        let d = match style {
            Style::Plain => inner,
            Style::Nested => {
                let again = extract(&mut ir, m, all, 8 * arm(k), 8);
                mux(&mut ir, m, en, inner, again)
            }
            Style::ResetHigh => mux(&mut ir, m, rst, zero, inner),
            Style::ResetLow => mux(&mut ir, m, rst, inner, zero),
        };
        ir.set_arg(*r, 1, d).unwrap();
        hits.push(hit);
    }
    output(&mut ir, m, "q", all);
    RowMem { ir, m, hits }
}

fn reg_name(ir: &WordIr, o: OpId) -> String {
    ir.str(craft_word::StrId::new(ir.op_attr(o)[1])).to_owned()
}

/// The registers of module `m`: (name, enable), by name.
fn regs_of(ir: &WordIr, m: WModuleId) -> Vec<(String, Option<ValueId>)> {
    let mut v: Vec<_> = ir
        .ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Reg)
        .map(|o| (reg_name(ir, o), shape(ir, value(ir, o)).en))
        .collect();
    v.sort();
    v
}

#[test]
fn a_row_that_reads_itself_through_the_concat_of_all_rows_holds() {
    let r = row_registers(16, Style::Plain, |k| k);
    let t = take_controls_with(&r.ir, ProofBudget::DEFAULT, &Job::default()).unwrap();
    assert_eq!((t.counts.hold_arms, t.counts.holds), (16, 16));
    let regs = regs_of(&t.ir, r.m);
    assert_eq!(regs.len(), 16);
    for k in 0..16usize {
        let name = format!("mem[{k}][7:0]");
        let (_, en) = regs.iter().find(|(n, _)| *n == name).expect(&name);
        assert_eq!(*en, Some(r.hits[k]), "{name}");
    }
    // The runner compares the next state of every register with the input, and the lowering
    // gives each flop the enable of its row.
    let (out, counts, l) = take(&r.ir);
    assert_eq!(counts.hold_arms, 16);
    // The exact check of the controls, against the input, finds nothing wrong and leaves
    // nothing open.
    assert_eq!(exact(&r.ir, &out).unwrap(), []);
    let q = out
        .ops_of(r.m)
        .into_iter()
        .find(|o| out.op_kind(*o) == OpKind::Output)
        .map(|o| out.op_args(o)[0])
        .unwrap();
    let lits = l.map.get(q).unwrap();
    for (i, node) in lits.iter().enumerate() {
        let info = l.bit.seq_info(l.bit.seq_of(node.node()).unwrap());
        assert_eq!(info.en, Some(lit(&l, r.hits[i / 8])), "bit {i}");
    }
    // The extracts of the hold arms are gone: nothing reads them.
    let extracts = out
        .ops_of(r.m)
        .into_iter()
        .filter(|o| out.op_kind(*o) == OpKind::Extract)
        .count();
    assert_eq!(extracts, 0);
}

#[test]
fn a_row_that_reads_another_row_through_the_concat_keeps_its_multiplexer() {
    // Row 3 holds the bits of row 4: not a hold of itself, so it gets no enable.
    let r = row_registers(16, Style::Plain, |k| if k == 3 { 4 } else { k });
    let (out, counts, _) = take(&r.ir);
    assert_eq!(counts.hold_arms, 15);
    assert_eq!(exact(&r.ir, &out).unwrap(), []);
    let regs = regs_of(&out, r.m);
    let plain: Vec<_> = regs.iter().filter(|(_, e)| e.is_none()).collect();
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0].0, "mem[3][7:0]");
}

#[test]
fn the_walk_goes_through_nested_holds_and_constant_branches() {
    for (style, arms) in [
        // Both holds of a row have the row as an arm.
        (Style::Nested, 32),
        (Style::ResetHigh, 16),
        (Style::ResetLow, 16),
    ] {
        let r = row_registers(16, style, |k| k);
        let (out, counts, _) = take(&r.ir);
        assert_eq!(counts.hold_arms, arms, "{style:?}");
        assert_eq!(exact(&r.ir, &out).unwrap(), [], "{style:?}");
        for o in out.ops_of(r.m) {
            if out.op_kind(o) != OpKind::Reg {
                continue;
            }
            let s = shape(&out, value(&out, o));
            assert!(s.en.is_some(), "{style:?} {}", reg_name(&out, o));
            assert_eq!(
                s.reset.is_some(),
                matches!(style, Style::ResetHigh | Style::ResetLow),
                "{style:?}"
            );
        }
        // No extract of the memory is left: every arm was found.
        let extracts = out
            .ops_of(r.m)
            .into_iter()
            .filter(|o| out.op_kind(*o) == OpKind::Extract)
            .count();
        assert_eq!(extracts, 0, "{style:?}");
    }
}

#[test]
fn a_memory_of_sixteen_thousand_rows_is_rewritten() {
    // Each row is found in the `concat` of all rows by an index, not by a scan.
    let rows = 16 * 1024;
    let r = row_registers(rows, Style::Plain, |k| k);
    let t = take_controls_with(&r.ir, ProofBudget::DEFAULT, &Job::default()).unwrap();
    assert_eq!(t.counts.hold_arms, rows);
    assert_eq!(t.counts.holds, rows);
}

// ---- arrays and memories ----------------------------------------------------------------------

/// An array register of two elements of two bits, named `name`, whose data `next(q)` may read
/// its own output.
fn array_reg(
    ir: &mut WordIr,
    m: WModuleId,
    name: &str,
    clk: ValueId,
    next: impl FnOnce(&mut WordIr, ValueId) -> ValueId,
) -> ValueId {
    let bits = Bits::from_u64(4, 0).unwrap();
    let seed = ir
        .add_op(
            m,
            OpSpec::ConstArray {
                bits: &bits,
                elem: 2,
            },
            None,
            None,
        )
        .unwrap();
    let seed = value(ir, seed);
    let op = ir
        .add_op(
            m,
            OpSpec::Reg {
                name,
                clk,
                d: seed,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    let q = value(ir, op);
    let d = next(ir, q);
    ir.set_arg(op, 1, d).unwrap();
    q
}

/// The element `i` of `a`, as an integer of two bits.
fn get(ir: &mut WordIr, m: WModuleId, a: ValueId, i: ValueId) -> ValueId {
    let op = ir.add_op(m, OpSpec::ArrayGet { a, i }, None, None).unwrap();
    value(ir, op)
}

/// Runs the pass through the runner and gives the Word IR and the counts.
fn take_arrays(ir: &WordIr) -> (WordIr, ControlCounts) {
    let mut s = subject(ir);
    let mut pass = FfExtract::default();
    run_pass(&mut env(), &mut pass, &mut s, &WordRefinement).unwrap_or_else(|d| panic!("{d:#?}"));
    let report = verify(&s.ir, &regions(), &VerifyOptions::structural(1000));
    assert_eq!(report.diags, []);
    (s.ir, pass.counts)
}

#[test]
fn an_array_register_takes_a_hold_and_a_reset_as_a_whole() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let (c, r, i) = (
        input(&mut ir, m, "c", 1),
        input(&mut ir, m, "r", 1),
        input(&mut ir, m, "i", 1),
    );
    let (e0, e1) = (input(&mut ir, m, "e0", 2), input(&mut ir, m, "e1", 2));
    let x = {
        let op = ir
            .add_op(m, OpSpec::ArrayCreate { args: &[e0, e1] }, None, None)
            .unwrap();
        value(&ir, op)
    };
    let zero = {
        let bits = Bits::from_u64(4, 0).unwrap();
        let op = ir
            .add_op(
                m,
                OpSpec::ConstArray {
                    bits: &bits,
                    elem: 2,
                },
                None,
                None,
            )
            .unwrap();
        value(&ir, op)
    };
    // if (r) q <= 0; else if (c) q <= x;
    let q = array_reg(&mut ir, m, "q[3:0]", clk, |ir, q| {
        let hold = mux(ir, m, c, x, q);
        mux(ir, m, r, zero, hold)
    });
    let o = get(&mut ir, m, q, i);
    output(&mut ir, m, "o", o);
    let (out, counts) = take_arrays(&ir);
    let s = shape(&out, q);
    assert_eq!((s.d, s.en), (x, Some(c)));
    assert_eq!(s.reset, Some((ResetKind::Sync, r, zero)));
    assert_eq!(out.value_ty(q), ir.value_ty(q));
    assert!(out.ops_of(m).iter().all(|o| out.op_kind(*o) != OpKind::Mux));
    assert_eq!(
        (counts.registers, counts.holds, counts.resets, counts.bits),
        (1, 1, 1, 4)
    );
}

/// Every op of every module of `ir`: kind, operands and attributes, in module and op order.
fn ops_text(ir: &WordIr) -> Vec<String> {
    let mut out = Vec::new();
    for m in ir.modules() {
        for op in ir.ops_of(m) {
            out.push(format!(
                "{:?} {:?} {:?}",
                ir.op_kind(op),
                ir.op_args(op),
                ir.op_attr(op)
            ));
        }
    }
    out
}

#[test]
fn random_nested_holds_keep_the_next_state_at_any_thread_count() {
    // Trees of multiplexers with the register output at random leaves, several 4-bit registers (the
    // narrowest the nested walk goes into) in a
    // module, with and without an enable and a reset of each kind. The runner checks the next states against the input,
    // `exact_holds` checks them run by run, and the result is the same at 1 and 8 threads.
    let mut nested = 0;
    for seed in 0..200u64 {
        let mut rng = Rng(seed);
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let clk = input(&mut ir, m, "clk", 1);
        let sels: Vec<ValueId> = (0..5)
            .map(|i| input(&mut ir, m, &format!("s{i}"), 1))
            .collect();
        let data: Vec<ValueId> = (0..3)
            .map(|i| input(&mut ir, m, &format!("x{i}"), 4))
            .collect();
        let zero = konst(&mut ir, m, 4, 0);
        for r in 0..3 {
            let en = (rng.below(2) == 0).then_some(sels[3]);
            let reset = match rng.below(4) {
                0 => Some(ResetKind::Sync),
                1 => Some(ResetKind::Async),
                2 if en.is_some() => Some(ResetKind::SyncEn),
                _ => None,
            }
            .map(|kind| Reset {
                kind,
                signal: sels[4],
                value: zero,
            });
            // A full tree of depth 2 to 4: each leaf is `q` or a data input.
            let depth = 2 + rng.below(3);
            let leaves: Vec<u64> = (0..1u64 << depth).map(|_| rng.below(4)).collect();
            let picks: Vec<usize> = (0..depth).map(|_| rng.below(4) as usize).collect();
            let q = fed_reg(
                &mut ir,
                m,
                &format!("q{r}[3:0]"),
                clk,
                4,
                en,
                reset,
                |ir, q| {
                    let mut level: Vec<ValueId> = leaves
                        .iter()
                        .map(|l| if *l == 0 { q } else { data[*l as usize - 1] })
                        .collect();
                    for s in &picks {
                        level = level
                            .chunks(2)
                            .map(|p| {
                                if p[0] == p[1] {
                                    p[0]
                                } else {
                                    mux(ir, m, sels[*s], p[0], p[1])
                                }
                            })
                            .collect();
                    }
                    level[0]
                },
            );
            output(&mut ir, m, &format!("q{r}"), q);
        }
        let (out, c, _) = take(&ir);
        assert_eq!(exact_holds(&ir, &out).unwrap(), 0, "seed {seed}");
        nested += c.nested_holds;
        let run = |threads: usize| {
            craft_kernel::pool(threads).unwrap().install(|| {
                let t = take_controls_with(&ir, ProofBudget::DEFAULT, &Job::default()).unwrap();
                (ops_text(&t.ir), t.counts)
            })
        };
        assert_eq!(run(1), run(8), "seed {seed}");
    }
    assert!(nested > 50, "{nested}");
}
