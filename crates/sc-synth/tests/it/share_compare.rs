//! Sharing of comparators across the arms of a select (`share_comparators`): the arms that the
//! condition of a select specialises, the identities and the shared compares, each exact on
//! every value (exhaustive with the reference evaluator), and that the lowering then makes
//! fewer arithmetic regions.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, x, y are operands, m the mode, s the swapped bound, o an output"
)]

use std::sync::{Arc, OnceLock};

use sc_api::knob::Knobs as _;
use sc_db::{Db, DpRegionTable, LibSet, LoadedLib};
use sc_kernel::Env;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_pass::run_pass;
use sc_synth::lower::check::self_check;
use sc_synth::{
    DontUse, LowerOpts, MatchLib, ShareComparators, ShareCounts, SynthKnobs, WordRefinement,
    WordSubject, canonicalise, lower, share_comparators,
};
use sc_word::{Bits, Evaluator, OpId, OpKind, OpSpec, Pred, ValueId, WModuleId, WordIr, refines};

// ---- the library ------------------------------------------------------------------------------

fn file(path: &std::path::Path) -> SourceFile {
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

// ---- building Word IR -------------------------------------------------------------------------

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

struct B {
    ir: WordIr,
    m: WModuleId,
    inputs: Vec<(ValueId, u32)>,
}

impl B {
    fn new(name: &str) -> B {
        let mut ir = WordIr::new();
        let m = ir.add_module(name).unwrap();
        B {
            ir,
            m,
            inputs: Vec::new(),
        }
    }

    fn input(&mut self, name: &str, width: u32) -> ValueId {
        let op = self
            .ir
            .add_op(self.m, OpSpec::Input { name, width }, None, None)
            .unwrap();
        let v = value(&self.ir, op);
        self.inputs.push((v, width));
        v
    }

    fn output(&mut self, name: &str, v: ValueId) {
        self.ir
            .add_op(self.m, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }

    fn op(&mut self, spec: OpSpec<'_>) -> ValueId {
        let op = self.ir.add_op(self.m, spec, None, None).unwrap();
        value(&self.ir, op)
    }

    fn nary(&mut self, kind: OpKind, args: &[ValueId]) -> ValueId {
        self.op(OpSpec::Nary { kind, args })
    }

    fn icmp(&mut self, pred: Pred, a: ValueId, b: ValueId) -> ValueId {
        self.op(OpSpec::Icmp { pred, a, b })
    }

    fn mux(&mut self, sel: ValueId, t: ValueId, f: ValueId) -> ValueId {
        self.op(OpSpec::Mux { sel, t, f })
    }

    fn konst(&mut self, width: u32, v: u64) -> ValueId {
        let bits = Bits::from_u64(width, v).unwrap();
        self.op(OpSpec::Const(&bits))
    }

    fn slice(&mut self, a: ValueId, low: u32, width: u32) -> ValueId {
        self.op(OpSpec::Slice { a, low, width })
    }

    /// `a == k` for a constant `k` of the width of `a`.
    fn is(&mut self, a: ValueId, k: u64) -> ValueId {
        let w = self.ir.value_width(a);
        let c = self.konst(w, k);
        self.icmp(Pred::Eq, a, c)
    }
}

fn count(ir: &WordIr, kind: OpKind) -> usize {
    ir.ops_of(ir.modules()[0])
        .into_iter()
        .filter(|o| ir.op_kind(*o) == kind)
        .count()
}

fn count_pred(ir: &WordIr, preds: &[Pred]) -> usize {
    ir.ops_of(ir.modules()[0])
        .into_iter()
        .filter(|o| ir.icmp_pred(*o).is_some_and(|p| preds.contains(&p)))
        .count()
}

const ORDER: [Pred; 4] = [Pred::Ult, Pred::Ule, Pred::Ugt, Pred::Uge];

fn outputs(ir: &WordIr) -> Vec<ValueId> {
    let m = ir.modules()[0];
    ir.ops_of(m)
        .into_iter()
        .filter(|op| ir.op_kind(*op) == OpKind::Output)
        .map(|op| ir.op_args(op)[0])
        .collect()
}

/// Every value of the inputs: each output of `after` refines the output of `before`.
fn refines_everywhere(before: &WordIr, after: &WordIr, inputs: &[(ValueId, u32)]) -> u64 {
    let eb = Evaluator::new(before, before.modules()[0]).unwrap();
    let ea = Evaluator::new(after, after.modules()[0]).unwrap();
    let (ob, oa) = (outputs(before), outputs(after));
    let bits: u32 = inputs.iter().map(|(_, w)| *w).sum();
    for p in 0..1u64 << bits {
        let mut at = 0;
        let free: Vec<(ValueId, Bits)> = inputs
            .iter()
            .map(|(v, w)| {
                let x = (p >> at) & ((1u64 << w) - 1);
                at += w;
                (*v, Bits::from_u64(*w, x).unwrap())
            })
            .collect();
        let vb = eb.eval(&free).unwrap();
        let va = ea.eval(&free).unwrap();
        for (b, a) in ob.iter().zip(&oa) {
            let x = &vb.iter().find(|(v, _)| v == b).unwrap().1;
            let y = &va.iter().find(|(v, _)| v == a).unwrap().1;
            assert!(refines(x, y), "pattern {p}: {x:?} against {y:?}");
        }
    }
    1u64 << bits
}

/// The arm step and then `canonicalise`, which shares the compares of one operand pair and
/// joins `or(eq, ult)`, as `synth.elaborate` runs them.
fn shared(ir: &WordIr) -> (WordIr, ShareCounts) {
    let (arms, counts) = share_comparators(ir).unwrap_or_else(|d| panic!("{d:#?}"));
    let (out, _) = canonicalise(&arms).unwrap_or_else(|d| panic!("{d:#?}"));
    (out, counts)
}

// ---- the arms of a select -----------------------------------------------------------------------

/// `onehot_mux(concat(m == 1, m == 2), ult(a, mux(m == 1, x, y)), ult(a, mux(m == 1, x, y)))`:
/// the first data is selected where `m` is 2, the second where `m` is 1. The module also has
/// `ult(a, x)` and `ult(a, y)`, which the arms join.
fn onehot_arms() -> B {
    let mut b = B::new("top");
    let m = b.input("m", 2);
    let a = b.input("a", 3);
    let x = b.input("x", 3);
    let y = b.input("y", 3);
    let is1 = b.is(m, 1);
    let is2 = b.is(m, 2);
    let s = b.mux(is1, x, y);
    let lt = b.icmp(Pred::Ult, a, s);
    let sel = b.nary(OpKind::Concat, &[is1, is2]);
    let o = b.op(OpSpec::OnehotMux {
        sel,
        data: &[lt, lt],
    });
    b.output("o", o);
    let (lx, ly) = (b.icmp(Pred::Ult, a, x), b.icmp(Pred::Ult, a, y));
    b.output("lx", lx);
    b.output("ly", ly);
    b
}

#[test]
fn the_arms_of_a_onehot_mux_take_the_value_their_condition_allows() {
    let b = onehot_arms();
    assert_eq!(count(&b.ir, OpKind::Mux), 1);
    let (after, counts) = shared(&b.ir);
    // `m == 1` takes `x`, `m == 2` takes `y`: the select folds in both arms and goes.
    assert_eq!(count(&after, OpKind::Mux), 0);
    assert_eq!(counts.arms, 2);
    // The arms read `ult(a, x)` and `ult(a, y)` of the module: no compare of their own.
    assert_eq!(count_pred(&after, &[Pred::Ult]), 2);
    assert_eq!(count_pred(&b.ir, &[Pred::Ult]), 3);
    assert_eq!(refines_everywhere(&b.ir, &after, &b.inputs), 1 << 11);
}

#[test]
fn a_mux_arm_takes_the_value_its_select_allows() {
    let mut b = B::new("top");
    let m = b.input("m", 2);
    let a = b.input("a", 3);
    let x = b.input("x", 3);
    let y = b.input("y", 3);
    let z = b.input("z", 3);
    let is2 = b.is(m, 2);
    let inner = b.mux(is2, x, y);
    let lt = b.icmp(Pred::Ult, a, inner);
    let ltz = b.icmp(Pred::Ult, a, z);
    // The one arm sees `m == 2`, the zero arm `m != 2`.
    let o = b.mux(is2, lt, ltz);
    b.output("o", o);
    let lx = b.icmp(Pred::Ult, a, x);
    b.output("lx", lx);
    let (after, counts) = shared(&b.ir);
    assert_eq!(count(&after, OpKind::Mux), 1, "only the outer select stays");
    assert_eq!(counts.arms, 1);
    assert_eq!(refines_everywhere(&b.ir, &after, &b.inputs), 1 << 14);
}

#[test]
fn a_set_of_values_decides_a_compare_that_one_value_would_not() {
    // Under `m != 0` the field is in {1, 2, 3}: `m == 0` is false there, so `t` is `m`, and
    // `ult(a, t)` is the `ult(a, m)` that the module has.
    let mut b = B::new("top");
    let m = b.input("m", 2);
    let a = b.input("a", 2);
    let c = b.input("c", 1);
    let m0 = b.is(m, 0);
    let nz = b.nary(OpKind::Not, &[m0]);
    let t = b.mux(m0, a, m);
    let lt = b.icmp(Pred::Ult, a, t);
    let o = b.mux(nz, lt, c);
    b.output("o", o);
    let lm = b.icmp(Pred::Ult, a, m);
    b.output("lm", lm);
    let (after, counts) = shared(&b.ir);
    assert!(counts.folds >= 1, "{counts:?}");
    assert_eq!(
        count(&after, OpKind::Mux),
        1,
        "the select of `t` is decided"
    );
    assert_eq!(refines_everywhere(&b.ir, &after, &b.inputs), 1 << 5);
}

#[test]
fn an_arm_that_nothing_decides_is_left_as_it_is() {
    let mut b = B::new("top");
    let m = b.input("m", 2);
    let a = b.input("a", 3);
    let x = b.input("x", 3);
    let y = b.input("y", 3);
    let is1 = b.is(m, 1);
    let lt = b.icmp(Pred::Ult, a, x);
    let ly = b.icmp(Pred::Ult, a, y);
    let o = b.mux(is1, lt, ly);
    b.output("o", o);
    let (after, counts) = shared(&b.ir);
    assert_eq!(counts, ShareCounts::default());
    assert_eq!(count(&after, OpKind::Icmp), count(&b.ir, OpKind::Icmp));
}

// ---- the identities and the shared compares ----------------------------------------------------

/// `ugt(a, b)`, `ult(b, a)`, `uge(a, b)`, `ule(b, a)` and `uge(b, a)`.
fn four_compares() -> B {
    let mut b = B::new("top");
    let a = b.input("a", 3);
    let c = b.input("b", 3);
    let o1 = b.icmp(Pred::Ugt, a, c);
    let o2 = b.icmp(Pred::Ult, c, a);
    let o3 = b.icmp(Pred::Uge, a, c);
    let o4 = b.icmp(Pred::Ule, c, a);
    let o5 = b.icmp(Pred::Uge, c, a);
    for (n, v) in [("o1", o1), ("o2", o2), ("o3", o3), ("o4", o4), ("o5", o5)] {
        b.output(n, v);
    }
    b
}

#[test]
fn a_compare_and_its_swap_and_complement_are_one_compare() {
    let b = four_compares();
    assert_eq!(count_pred(&b.ir, &ORDER), 5);
    let (after, counts) = shared(&b.ir);
    // `ugt(a, b) = ult(b, a)`; `uge(a, b) = not ult(a, b) = ule(b, a)`; `uge(b, a)` is `not
    // ult(b, a)`, which the first group already has: two compares and their complements.
    assert_eq!(count_pred(&after, &ORDER), 2, "{counts:?}");
    assert!(count(&after, OpKind::Not) <= 2);
    assert_eq!(refines_everywhere(&b.ir, &after, &b.inputs), 1 << 6);
}

#[test]
fn equal_or_greater_is_one_compare() {
    let mut b = B::new("top");
    let a = b.input("a", 3);
    let c = b.input("b", 3);
    let eq = b.icmp(Pred::Eq, c, a);
    let gt = b.icmp(Pred::Ugt, a, c);
    let ge = b.nary(OpKind::Or, &[eq, gt]);
    let lt = b.icmp(Pred::Ult, a, c);
    let le = b.nary(OpKind::Or, &[eq, lt]);
    b.output("ge", ge);
    b.output("le", le);
    let (after, counts) = shared(&b.ir);
    let _ = counts;
    assert_eq!(count(&after, OpKind::Or), 0);
    assert_eq!(refines_everywhere(&b.ir, &after, &b.inputs), 1 << 6);
}

// ---- a protection unit -------------------------------------------------------------------------

/// The match of one region of a protection unit, for the address `a`: `prev` is the entry of
/// the region before and `cur` the entry of this one, `cfg` the configuration (mode in bits 3
/// and 4: 0 off, 1 top of range, 2 and 3 naturally aligned). The bound of the top of range reads
/// `prev` where the mode is 1, and the mask is all ones there.
fn unit() -> B {
    let mut b = B::new("top");
    let cfg = b.input("cfg", 5);
    let a = b.input("a", 4);
    let prev = b.input("prev", 4);
    let cur = b.input("cur", 4);
    let mode = b.slice(cfg, 3, 2);
    let tor_sel = b.slice(cfg, 3, 2);
    let tor = b.is(tor_sel, 1);
    let s = b.mux(tor, prev, cur);
    // The mask of the aligned modes is read from `s`; the top of range compares every bit.
    let ones = b.konst(4, 15);
    let low = b.slice(s, 0, 2);
    let three = b.konst(2, 3);
    let hi = b.nary(OpKind::Or, &[low, three]);
    let napot = b.nary(OpKind::Concat, &[three, hi]);
    let mask = b.mux(tor, ones, napot);
    let am = b.nary(OpKind::And, &[a, mask]);
    let sm = b.nary(OpKind::And, &[s, mask]);
    let eq = b.icmp(Pred::Eq, am, sm);
    let gt = b.icmp(Pred::Ugt, a, s);
    let lt = b.icmp(Pred::Ult, a, cur);
    let ge = b.nary(OpKind::Or, &[eq, gt]);
    let tor_hit = b.nary(OpKind::And, &[ge, lt]);
    let m0 = b.is(mode, 0);
    let m2 = b.is(mode, 2);
    let m3 = b.is(mode, 3);
    let zero = b.konst(1, 0);
    let sel = b.nary(OpKind::Concat, &[tor, m3, m2, m0]);
    let hit = b.op(OpSpec::OnehotMux {
        sel,
        data: &[zero, eq, eq, tor_hit],
    });
    b.output("hit", hit);
    // The compare of the region before, which `uge(a, prev)` is the complement of.
    let lt_prev = b.icmp(Pred::Ult, a, prev);
    b.output("lt_prev", lt_prev);
    b
}

#[test]
fn a_protection_unit_region_shares_the_compare_of_the_region_before() {
    let u = unit();
    // `gt` and the two `lt` before; `eq` is not a carry chain.
    assert_eq!(count_pred(&u.ir, &ORDER), 3);
    let (after, counts) = shared(&u.ir);
    assert_eq!(count_pred(&after, &ORDER), 2, "{counts:?}");
    assert_eq!(
        counts.arms, 1,
        "only the arm of the top of range joins a compare"
    );
    // The equality that the two aligned modes read stays one op: their arms are not cloned.
    assert_eq!(
        count_pred(&after, &[Pred::Eq]),
        count_pred(&u.ir, &[Pred::Eq])
    );
    // `canonicalise` may fold a select that the arm step left (a select of two constants).
    assert!(count(&after, OpKind::Mux) <= count(&u.ir, OpKind::Mux));
    refines_everywhere(&u.ir, &after, &u.inputs);
}

#[test]
fn the_pass_runs_through_the_runner_and_its_self_check() {
    let u = unit();
    let mut env = Env::default();
    for d in SynthKnobs::defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "share".into();
    env.seed = 1;
    let mut s = WordSubject {
        ir: u.ir.clone(),
        regions: regions(),
        onehot_conflicts: 1000,
    };
    let mut pass = ShareComparators::default();
    run_pass(&mut env, &mut pass, &mut s, &WordRefinement).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(
        count_pred(&s.ir, &ORDER),
        3,
        "the arm step alone leaves the compares"
    );
}

// ---- the lowering -------------------------------------------------------------------------------

fn region_count(ir: &WordIr) -> usize {
    let opts = LowerOpts {
        arith_regions: Some(0),
        ..LowerOpts::default()
    };
    let l = lower(ir, sky130(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
    let found = self_check(ir, &l, 8, 7).unwrap();
    assert!(found.is_empty(), "{found:#?}");
    l.regions.len()
}

#[test]
fn the_lowering_makes_a_region_less_for_each_shared_compare() {
    let u = unit();
    let (after, _) = shared(&u.ir);
    assert_eq!(region_count(&u.ir), 3);
    assert_eq!(region_count(&after), 2);
    let b = four_compares();
    let (after, _) = shared(&b.ir);
    assert!(region_count(&after) < region_count(&b.ir));
}

// ---- instances ---------------------------------------------------------------------------------

#[test]
fn two_instances_of_one_module_share_nothing() {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let input = |ir: &mut WordIr, m: WModuleId, name: &str| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: 3 }, None, None)
            .unwrap();
        value(ir, op)
    };
    let (a, c) = (input(&mut ir, leaf, "a"), input(&mut ir, leaf, "b"));
    let op = ir
        .add_op(
            leaf,
            OpSpec::Icmp {
                pred: Pred::Ult,
                a,
                b: c,
            },
            None,
            None,
        )
        .unwrap();
    let lt = value(&ir, op);
    ir.add_op(
        leaf,
        OpSpec::Output {
            name: "o",
            value: lt,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let (x, y) = (input(&mut ir, top, "x"), input(&mut ir, top, "y"));
    let mut outs = Vec::new();
    for name in ["u0", "u1"] {
        let op = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: leaf,
                    name,
                    args: &[x, y],
                },
                None,
                None,
            )
            .unwrap();
        outs.push(value(&ir, op));
    }
    // The module around the instances has the same compare twice, which it shares.
    for (pred, a, b) in [(Pred::Ugt, y, x), (Pred::Ult, x, y)] {
        let op = ir
            .add_op(top, OpSpec::Icmp { pred, a, b }, None, None)
            .unwrap();
        outs.push(value(&ir, op));
    }
    for (name, v) in ["p", "q", "r", "s"].into_iter().zip(outs) {
        ir.add_op(top, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    let (after, counts) = shared(&ir);
    let insts = after
        .ops_of(top)
        .into_iter()
        .filter(|o| after.op_kind(*o) == OpKind::Inst)
        .count();
    assert_eq!(insts, 2, "both instances stay");
    assert_eq!(after.ops_of(leaf).len(), ir.ops_of(leaf).len());
    let _ = counts;
    let cmp = |ir: &WordIr| {
        ir.ops_of(top)
            .into_iter()
            .filter(|o| ir.icmp_pred(*o).is_some())
            .count()
    };
    assert_eq!(cmp(&ir), 2);
    assert_eq!(cmp(&after), 1);
}

// ---- ops the pass leaves alone ------------------------------------------------------------------

#[test]
fn an_arm_through_an_add_is_left_alone() {
    // The arm joins `ult(a, b)` through `or(eq, ugt)` once the field decides `w`, and also reads an `eq` of the sum `d`
    // that depends on the field. The sum is read by an output too: it is never cloned, since
    // the lowering opens a region for each `add`, and a clone would be a second op for it.
    let mut b = B::new("top");
    let m = b.input("m", 2);
    let a = b.input("a", 3);
    let c = b.input("b", 3);
    let x = b.input("x", 3);
    let y = b.input("y", 3);
    let z = b.input("z", 3);
    let k = b.input("k", 1);
    let is1 = b.is(m, 1);
    let s = b.mux(is1, x, y);
    let one = b.konst(3, 1);
    let d = b.nary(OpKind::Add, &[s, one]);
    let w = b.mux(is1, c, y);
    let eq = b.icmp(Pred::Eq, a, w);
    let gt = b.icmp(Pred::Ugt, a, w);
    let ge = b.nary(OpKind::Or, &[eq, gt]);
    let de = b.icmp(Pred::Eq, d, z);
    let arm = b.nary(OpKind::And, &[ge, de]);
    let o = b.mux(is1, arm, k);
    let lt = b.icmp(Pred::Ult, a, c);
    b.output("o", o);
    b.output("d", d);
    b.output("lt", lt);
    let (after, counts) = shared(&b.ir);
    assert_eq!(counts.arms, 1, "{counts:?}");
    assert_eq!(count(&after, OpKind::Add), 1, "no clone of the sum");
    assert_eq!(refines_everywhere(&b.ir, &after, &b.inputs), 1 << 18);
}

#[test]
fn a_tagged_compare_is_neither_replaced_nor_a_stand_in() {
    let mut b = B::new("top");
    let a = b.input("a", 3);
    let c = b.input("b", 3);
    let region = Some(sc_core::id::DpRegionId::new(0));
    let t =
        b.ir.add_op(
            b.m,
            OpSpec::Icmp {
                pred: Pred::Ugt,
                a,
                b: c,
            },
            region,
            None,
        )
        .unwrap();
    let o1 = value(&b.ir, t);
    let o2 = b.icmp(Pred::Ult, c, a);
    let o3 = b.icmp(Pred::Uge, c, a);
    let o4 = b.icmp(Pred::Uge, a, c);
    let o5 = b.icmp(Pred::Ule, c, a);
    for (n, v) in [("o1", o1), ("o2", o2), ("o3", o3), ("o4", o4), ("o5", o5)] {
        b.output(n, v);
    }
    let (after, _) = shared(&b.ir);
    let tagged = after
        .ops_of(after.modules()[0])
        .into_iter()
        .filter(|o| after.op_dp_region(*o).is_some())
        .count();
    assert_eq!(tagged, 1, "the tagged compare stays");
    // `ult(b, a)` and its complement `uge(b, a)` are one pair, `uge(a, b)` and `ule(b, a)` the
    // other; the tagged `ugt(a, b)` is none of them.
    assert_eq!(
        count_pred(&after, &ORDER),
        3,
        "tagged, one `ult` of each pair"
    );
    assert_eq!(refines_everywhere(&b.ir, &after, &b.inputs), 1 << 6);
}
