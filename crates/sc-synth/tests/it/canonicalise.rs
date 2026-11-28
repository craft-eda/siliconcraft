//! Canonicalisation and folding of the Word IR (`canonicalise`): one unit test for each rule
//! of `sc_word::fold` (a positive case, a negative case where it must not fire) and for the
//! marks. Each case runs at widths 1 to 4 and at wider widths. At widths 1 to 4 it is exhaustive
//! with the reference evaluator: each free value (a `dontcare`) is an input shared by its
//! readers, and for every input and every choice on the rewritten side some choice on the
//! original side gives the same outputs. At wider widths it is proved by SAT on the lowered
//! circuits of the two sides with the free values as inputs, the original side with the choice
//! that matches. The golden lowering is never the oracle: it fixes every free value.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    reason = "tests; a, b are operands, s a select, t a one-hot select, w a width"
)]

use sc_api::knob::Knobs as _;
use sc_bit::name_key;
use sc_check::{CheckOpts, OutStatus, check_comb, comb_cut, pair};
use sc_core::id::DpRegionId;
use sc_kernel::{Env, Job};
use sc_pass::run_pass;
use sc_sat::{BatSolver, Budget};
use sc_synth::{
    CanonCounts, Canonicalise, LowerOpts, SynthKnobs, WordRefinement, WordSubject, canonicalise,
    lower,
};
use sc_word::{
    Bits, Evaluator, OpId, OpKind, OpSpec, Pred, Rule, StrId, ValueId, WModuleId, WordIr, refines,
};

use crate::common::fixture::{libs, match_lib};

fn regions() -> sc_db::DpRegionTable {
    let mut db = sc_db::Db::new();
    let mut t = db.begin();
    t.add_dp_region("r0");
    let _ = t.commit("regions");
    db.snapshot().design.dp_regions.clone()
}

// ---- building ---------------------------------------------------------------------------------

struct B {
    ir: WordIr,
    m: WModuleId,
}

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

impl B {
    fn new() -> B {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        B { ir, m }
    }

    fn input(&mut self, name: &str, width: u32) -> ValueId {
        let op = self
            .ir
            .add_op(self.m, OpSpec::Input { name, width }, None, None)
            .unwrap();
        value(&self.ir, op)
    }

    fn out(&mut self, name: &str, v: ValueId) {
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

    fn n1(&mut self, kind: OpKind, a: ValueId) -> ValueId {
        self.nary(kind, &[a])
    }

    fn n2(&mut self, kind: OpKind, a: ValueId, b: ValueId) -> ValueId {
        self.nary(kind, &[a, b])
    }

    fn cmp(&mut self, pred: Pred, a: ValueId, b: ValueId) -> ValueId {
        self.op(OpSpec::Icmp { pred, a, b })
    }

    fn k(&mut self, width: u32, v: u64) -> ValueId {
        let bits = Bits::from_u64(width, v).unwrap();
        self.op(OpSpec::Const(&bits))
    }

    fn ones(&mut self, width: u32) -> ValueId {
        self.k(width, (1u64 << width) - 1)
    }

    fn slice(&mut self, a: ValueId, low: u32, width: u32) -> ValueId {
        self.op(OpSpec::Slice { a, low, width })
    }

    fn ext(&mut self, kind: OpKind, a: ValueId, width: u32) -> ValueId {
        self.op(OpSpec::Ext { kind, a, width })
    }

    fn mux(&mut self, sel: ValueId, t: ValueId, f: ValueId) -> ValueId {
        self.op(OpSpec::Mux { sel, t, f })
    }

    fn dc(&mut self, width: u32) -> ValueId {
        self.op(OpSpec::DontCare { width })
    }
}

/// The operands of a case: `a` and `b` of the width under test, `s` of one bit, `t` of two.
struct Ops {
    w: u32,
    a: ValueId,
    b: ValueId,
    s: ValueId,
    t: ValueId,
}

fn run(ir: &WordIr) -> (WordIr, CanonCounts) {
    canonicalise(ir).unwrap_or_else(|d| panic!("{d:#?}"))
}

fn outputs(ir: &WordIr) -> Vec<ValueId> {
    ir.ops_of(ir.modules()[0])
        .into_iter()
        .filter(|op| ir.op_kind(*op) == OpKind::Output)
        .map(|op| ir.op_args(op)[0])
        .collect()
}

/// The kinds of the live ops that are no port, sorted by code.
fn kinds(ir: &WordIr) -> Vec<OpKind> {
    let mut v: Vec<OpKind> = ir
        .ops_of(ir.modules()[0])
        .into_iter()
        .map(|o| ir.op_kind(o))
        .filter(|k| !matches!(k, OpKind::Input | OpKind::Output))
        .collect();
    v.sort_by_key(|k| k.code());
    v
}

fn sorted(k: &[OpKind]) -> Vec<OpKind> {
    let mut v = k.to_vec();
    v.sort_by_key(|k| k.code());
    v
}

// ---- the two proofs ---------------------------------------------------------------------------

/// A copy of the module with each `dontcare` an input `dc<k>`, and the list of those inputs.
fn freed(ir: &WordIr) -> (WordIr, Vec<(ValueId, u32)>) {
    let m = ir.modules()[0];
    let mut b = B::new();
    let mut map: std::collections::HashMap<u32, ValueId> = std::collections::HashMap::new();
    let mut dcs = Vec::new();
    // The pass appends the ops it makes, so a reader may come before its operand: copy in an
    // order in which every operand is made first.
    let all = ir.ops_of(m);
    let outs: Vec<OpId> = all
        .iter()
        .copied()
        .filter(|o| ir.op_kind(*o) == OpKind::Output)
        .collect();
    let mut todo: Vec<OpId> = all
        .into_iter()
        .filter(|o| ir.op_kind(*o) != OpKind::Output)
        .collect();
    while !todo.is_empty() {
        let before = todo.len();
        let mut later = Vec::new();
        for op in todo {
            if !ir.op_args(op).iter().all(|a| map.contains_key(&a.raw())) {
                later.push(op);
                continue;
            }
            let args: Vec<ValueId> = ir.op_args(op).iter().map(|a| map[&a.raw()]).collect();
            let w = ir
                .op_results(op)
                .next()
                .map_or(0, |r| ir.value_width(ValueId::new(r)));
            let attr = ir.op_attr(op);
            let new = match ir.op_kind(op) {
                OpKind::Input => {
                    let name = ir.str(StrId::new(attr[0])).to_owned();
                    Some(b.input(&name, w))
                }
                OpKind::Output => None,
                OpKind::Const => Some(b.op(OpSpec::Const(&ir.const_bits(op)))),
                OpKind::DontCare => {
                    let v = b.input(&format!("dc{}", dcs.len()), w);
                    dcs.push((v, w));
                    Some(v)
                }
                OpKind::Icmp => Some(b.cmp(ir.icmp_pred(op).unwrap(), args[0], args[1])),
                OpKind::Slice => Some(b.slice(args[0], attr[0], w)),
                OpKind::Replicate => Some(b.op(OpSpec::Replicate {
                    a: args[0],
                    count: attr[0],
                })),
                k @ (OpKind::Zext | OpKind::Sext) => Some(b.ext(k, args[0], w)),
                OpKind::Mux => Some(b.mux(args[0], args[1], args[2])),
                OpKind::OnehotMux => Some(b.op(OpSpec::OnehotMux {
                    sel: args[0],
                    data: &args[1..],
                })),
                k => Some(b.nary(k, &args)),
            };
            if let Some(n) = new {
                map.insert(value(ir, op).raw(), n);
            }
        }
        assert!(later.len() < before, "a cycle of ops");
        todo = later;
    }
    for op in outs {
        let name = ir.str(StrId::new(ir.op_attr(op)[0])).to_owned();
        b.out(&name, map[&ir.op_args(op)[0].raw()]);
    }
    (b.ir, dcs)
}

fn inputs_of(ir: &WordIr) -> Vec<(String, ValueId, u32)> {
    ir.ops_of(ir.modules()[0])
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Input)
        .map(|o| {
            (
                ir.str(StrId::new(ir.op_attr(o)[0])).to_owned(),
                value(ir, o),
                ir.value_width(value(ir, o)),
            )
        })
        .collect()
}

/// For every input and every choice of the free values of `after`, some choice of the free
/// values of `before` gives the same outputs.
fn exhaustive(before: &WordIr, after: &WordIr) {
    let (bf, bdc) = freed(before);
    let (af, adc) = freed(after);
    let (eb, ea) = (
        Evaluator::new(&bf, bf.modules()[0]).unwrap(),
        Evaluator::new(&af, af.modules()[0]).unwrap(),
    );
    let (ob, oa) = (outputs(&bf), outputs(&af));
    let (ib, ia) = (inputs_of(&bf), inputs_of(&af));
    let real: Vec<&(String, ValueId, u32)> =
        ib.iter().filter(|(n, _, _)| !n.starts_with("dc")).collect();
    let bits: u32 = real.iter().map(|(_, _, w)| *w).sum();
    let (nb, na): (u32, u32) = (
        bdc.iter().map(|(_, w)| *w).sum(),
        adc.iter().map(|(_, w)| *w).sum(),
    );
    assert!(bits + nb + na <= 20, "{bits} {nb} {na}");
    let assign = |list: &[(String, ValueId, u32)], real_p: u64, dc_p: u64| {
        let mut at = 0;
        let mut dat = 0;
        let mut free = Vec::new();
        for (n, v, w) in list {
            let (src, pos) = if n.starts_with("dc") {
                (dc_p, &mut dat)
            } else {
                (real_p, &mut at)
            };
            let x = (src >> *pos) & ((1u64 << w) - 1);
            *pos += w;
            free.push((*v, Bits::from_u64(*w, x).unwrap()));
        }
        free
    };
    let get = |vals: &[(ValueId, sc_word::Val)], v: ValueId| {
        vals.iter().find(|(id, _)| *id == v).unwrap().1.clone()
    };
    for p in 0..1u64 << bits {
        // The input names of the two sides are the same, in the same order.
        let ra: Vec<(String, ValueId, u32)> = ia.clone();
        for ca in 0..1u64 << na {
            let va = ea.eval(&assign(&ra, p, ca)).unwrap();
            let target: Vec<_> = oa.iter().map(|v| get(&va, *v)).collect();
            let ok = (0..1u64 << nb).any(|cb| {
                let vb = eb.eval(&assign(&ib, p, cb)).unwrap();
                ob.iter()
                    .zip(&target)
                    .all(|(o, t)| refines(&get(&vb, *o), t))
            });
            if !ok {
                let vb = eb.eval(&assign(&ib, p, 0)).unwrap();
                let want: Vec<_> = ob.iter().map(|o| get(&vb, *o)).collect();
                panic!(
                    "pattern {p}, choice {ca}: no original choice matches: before {want:?} after {target:?}"
                );
            }
        }
    }
}

/// The two modules lowered with the free values as inputs and proved equal output by output.
fn proved_equal(before: &WordIr, after: &WordIr) {
    let (bf, _) = freed(before);
    let (af, _) = freed(after);
    let lb = lower(&bf, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let la = lower(&af, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let (mb, ma) = (lb.bit.modules()[0], la.bit.modules()[0]);
    let pairs = pair(
        &comb_cut(&lb.bit, mb),
        &comb_cut(&la.bit, ma),
        &name_key(&lb.bit, mb),
        &name_key(&la.bit, ma),
    )
    .unwrap();
    let opts = CheckOpts {
        sim_words: 8,
        budget: Budget::conflicts(2_000_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 5,
    };
    let mut solver = BatSolver::new();
    let report = check_comb(
        (&lb.bit, mb),
        (&la.bit, ma),
        &pairs,
        &opts,
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    assert_ne!(report.outputs.len(), 0);
    for (point, status) in &report.outputs {
        assert_eq!(status, &OutStatus::Equal, "{point:?}");
    }
}

fn verified(ir: &WordIr) {
    let report = sc_word::verify(ir, &regions(), &sc_word::VerifyOptions::structural(1000));
    assert!(
        !report
            .diags
            .iter()
            .any(|d| d.severity() == sc_api::diag::Severity::Error),
        "{:#?}",
        report.diags
    );
}

// ---- the cases --------------------------------------------------------------------------------

type Build<'a> = &'a dyn Fn(&mut B, &Ops) -> Vec<ValueId>;

/// A rule under test: whether it fires, from which width, the kinds that are left, and the
/// wider widths for the SAT proof.
struct Case {
    rule: Rule,
    fires: bool,
    min_w: u32,
    kinds: Option<Vec<OpKind>>,
    wide: &'static [u32],
}

impl Case {
    fn pos(rule: Rule) -> Case {
        Case {
            rule,
            fires: true,
            min_w: 1,
            kinds: None,
            wide: &[8, 16],
        }
    }

    fn neg(rule: Rule) -> Case {
        Case {
            fires: false,
            ..Case::pos(rule)
        }
    }

    fn from(mut self, w: u32) -> Case {
        self.min_w = w;
        self
    }

    fn left(mut self, k: &[OpKind]) -> Case {
        self.kinds = Some(sorted(k));
        self
    }

    fn wide(mut self, w: &'static [u32]) -> Case {
        self.wide = w;
        self
    }
}

fn module(w: u32, build: Build<'_>) -> Option<B> {
    let mut b = B::new();
    let o = Ops {
        w,
        a: b.input("a", w),
        b: b.input("b", w),
        s: b.input("s", 1),
        t: b.input("t", 2),
    };
    let outs = build(&mut b, &o);
    if outs.is_empty() {
        return None;
    }
    for (i, v) in outs.iter().enumerate() {
        b.out(&format!("o{i}"), *v);
    }
    Some(b)
}

/// Runs the case at every width; `matched` builds the original side with the choice of the
/// free values that the rewritten side matches, for the SAT proof.
fn check_matched(c: &Case, build: Build<'_>, matched: Option<Build<'_>>) -> Vec<WordIr> {
    let mut afters = Vec::new();
    for w in (c.min_w..=4).chain(c.wide.iter().copied()) {
        let Some(b) = module(w, build) else { continue };
        let (after, counts) = run(&b.ir);
        let n = counts.stats.count(c.rule);
        assert_eq!(
            n > 0,
            c.fires,
            "{} at width {w}: fired {n} times",
            c.rule.name()
        );
        if let Some(k) = &c.kinds {
            assert_eq!(&kinds(&after), k, "{} at width {w}", c.rule.name());
        }
        verified(&after);
        if w <= 4 {
            exhaustive(&b.ir, &after);
        } else {
            match matched {
                Some(m) => proved_equal(&module(w, m).unwrap().ir, &after),
                None => proved_equal(&b.ir, &after),
            }
        }
        afters.push(after);
    }
    assert!(!afters.is_empty());
    afters
}

fn check(c: &Case, build: Build<'_>) -> Vec<WordIr> {
    check_matched(c, build, None)
}

// ---- constant folding --------------------------------------------------------------------------

#[test]
fn const_fold_folds_an_op_of_constants() {
    let c = Case::pos(Rule::ConstFold).left(&[OpKind::Const]);
    check(&c, &|b, o| {
        let (x, y) = (b.k(o.w, 1), b.k(o.w, 1));
        vec![b.n2(OpKind::Add, x, y)]
    });
}

#[test]
fn const_fold_folds_every_kind_of_op() {
    let c = Case::pos(Rule::ConstFold).from(2);
    let afters = check(&c, &|b, o| {
        let w = o.w;
        let (x, y) = (b.k(w, 2), b.k(w, 1));
        let one = b.k(1, 1);
        let sel = b.k(2, 2);
        let mut v = Vec::new();
        for k in [
            OpKind::Add,
            OpKind::Sub,
            OpKind::Mul,
            OpKind::DivU,
            OpKind::DivS,
            OpKind::ModU,
            OpKind::ModS,
            OpKind::And,
            OpKind::Or,
            OpKind::Xor,
            OpKind::Shl,
            OpKind::ShrU,
            OpKind::ShrS,
        ] {
            v.push(b.n2(k, x, y));
        }
        for k in [
            OpKind::Neg,
            OpKind::Not,
            OpKind::AndR,
            OpKind::OrR,
            OpKind::XorR,
        ] {
            v.push(b.n1(k, x));
        }
        v.push(b.cmp(Pred::Ult, x, y));
        v.push(b.cmp(Pred::Sge, x, y));
        v.push(b.slice(x, 1, 1));
        v.push(b.n2(OpKind::Concat, x, y));
        v.push(b.op(OpSpec::Replicate { a: x, count: 2 }));
        v.push(b.ext(OpKind::Zext, x, w + 1));
        v.push(b.ext(OpKind::Sext, x, w + 1));
        v.push(b.mux(one, x, y));
        v.push(b.op(OpSpec::OnehotMux { sel, data: &[x, y] }));
        v
    });
    for a in afters {
        assert!(
            kinds(&a).iter().all(|k| *k == OpKind::Const),
            "{:?}",
            kinds(&a)
        );
    }
}

#[test]
fn const_fold_leaves_a_division_by_zero() {
    // The result has don't-care bits, so no constant stands for it.
    let c = Case::neg(Rule::ConstFold).left(&[OpKind::Const, OpKind::Const, OpKind::DivU]);
    check(&c, &|b, o| {
        let (x, z) = (b.k(o.w, 1), b.k(o.w, 0));
        vec![b.n2(OpKind::DivU, x, z)]
    });
}

#[test]
fn const_fold_leaves_a_select_that_is_not_one_hot() {
    let c = Case::neg(Rule::ConstFold).wide(&[]);
    check(&c, &|b, o| {
        let sel = b.k(2, 3);
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.b],
        })]
    });
}

// ---- identities --------------------------------------------------------------------------------

macro_rules! unit_case {
    ($pos:ident, $neg:ident, $rule:expr, $pos_kinds:expr,
     |$b:ident, $o:ident| $pos_build:expr, |$nb:ident, $no:ident| $neg_build:expr) => {
        #[test]
        fn $pos() {
            let c = Case::pos($rule).left($pos_kinds);
            check(&c, &|$b, $o| $pos_build);
        }

        #[test]
        fn $neg() {
            let c = Case::neg($rule);
            check(&c, &|$nb, $no| $neg_build);
        }
    };
}

unit_case!(
    and_zero_is_zero,
    and_zero_needs_a_zero,
    Rule::AndZero,
    &[OpKind::Const],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::And, o.a, z)]
    },
    |b, o| {
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::And, o.a, x)]
    }
);
unit_case!(
    and_ones_drops_the_ones,
    and_ones_needs_all_ones,
    Rule::AndOnes,
    &[],
    |b, o| {
        let x = b.ones(o.w);
        vec![b.n2(OpKind::And, o.a, x)]
    },
    |b, o| {
        if o.w < 2 {
            return vec![];
        }
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::And, o.a, x)]
    }
);
unit_case!(
    and_self_is_one_operand,
    and_self_needs_equal_operands,
    Rule::AndSelf,
    &[],
    |b, o| vec![b.n2(OpKind::And, o.a, o.a)],
    |b, o| vec![b.n2(OpKind::And, o.a, o.b)]
);
unit_case!(
    and_not_self_is_zero,
    and_not_self_needs_the_same_value,
    Rule::AndNotSelf,
    &[OpKind::Const],
    |b, o| {
        let n = b.n1(OpKind::Not, o.a);
        vec![b.n2(OpKind::And, o.a, n)]
    },
    |b, o| {
        let n = b.n1(OpKind::Not, o.b);
        vec![b.n2(OpKind::And, o.a, n)]
    }
);
unit_case!(
    or_ones_is_ones,
    or_ones_needs_all_ones,
    Rule::OrOnes,
    &[OpKind::Const],
    |b, o| {
        let x = b.ones(o.w);
        vec![b.n2(OpKind::Or, o.a, x)]
    },
    |b, o| {
        if o.w < 2 {
            return vec![];
        }
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::Or, o.a, x)]
    }
);
unit_case!(
    or_zero_drops_the_zero,
    or_zero_needs_a_zero,
    Rule::OrZero,
    &[],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::Or, o.a, z)]
    },
    |b, o| {
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::Or, o.a, x)]
    }
);
unit_case!(
    or_self_is_one_operand,
    or_self_needs_equal_operands,
    Rule::OrSelf,
    &[],
    |b, o| vec![b.n2(OpKind::Or, o.a, o.a)],
    |b, o| vec![b.n2(OpKind::Or, o.a, o.b)]
);
unit_case!(
    or_not_self_is_ones,
    or_not_self_needs_the_same_value,
    Rule::OrNotSelf,
    &[OpKind::Const],
    |b, o| {
        let n = b.n1(OpKind::Not, o.a);
        vec![b.n2(OpKind::Or, n, o.a)]
    },
    |b, o| {
        let n = b.n1(OpKind::Not, o.b);
        vec![b.n2(OpKind::Or, n, o.a)]
    }
);
unit_case!(
    xor_zero_drops_the_zero,
    xor_zero_needs_a_zero,
    Rule::XorZero,
    &[],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::Xor, o.a, z)]
    },
    |b, o| {
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::Xor, o.a, x)]
    }
);
unit_case!(
    xor_self_is_zero,
    xor_self_needs_equal_operands,
    Rule::XorSelf,
    &[OpKind::Const],
    |b, o| vec![b.n2(OpKind::Xor, o.a, o.a)],
    |b, o| vec![b.n2(OpKind::Xor, o.a, o.b)]
);
unit_case!(
    add_zero_drops_the_zero,
    add_zero_needs_a_zero,
    Rule::AddZero,
    &[],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::Add, z, o.a)]
    },
    |b, o| {
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::Add, x, o.a)]
    }
);
unit_case!(
    sub_zero_is_the_minuend,
    sub_zero_needs_a_zero_subtrahend,
    Rule::SubZero,
    &[],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::Sub, o.a, z)]
    },
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::Sub, z, o.a)]
    }
);
unit_case!(
    sub_self_is_zero,
    sub_self_needs_equal_operands,
    Rule::SubSelf,
    &[OpKind::Const],
    |b, o| vec![b.n2(OpKind::Sub, o.a, o.a)],
    |b, o| vec![b.n2(OpKind::Sub, o.a, o.b)]
);
unit_case!(
    mul_one_is_the_other_operand,
    mul_one_needs_a_one,
    Rule::MulOne,
    &[],
    |b, o| {
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::Mul, x, o.a), b.n2(OpKind::Mul, o.b, x)]
    },
    |b, o| vec![b.n2(OpKind::Mul, o.a, o.b)]
);
unit_case!(
    mul_zero_is_zero,
    mul_zero_needs_a_zero,
    Rule::MulZero,
    &[OpKind::Const],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::Mul, o.a, z)]
    },
    |b, o| vec![b.n2(OpKind::Mul, o.a, o.b)]
);
unit_case!(
    double_not_is_the_operand,
    a_single_not_stays,
    Rule::DoubleNot,
    &[],
    |b, o| {
        let n = b.n1(OpKind::Not, o.a);
        vec![b.n1(OpKind::Not, n)]
    },
    |b, o| {
        let n = b.n1(OpKind::Not, o.a);
        vec![b.n1(OpKind::Neg, n)]
    }
);
unit_case!(
    double_neg_is_the_operand,
    a_single_neg_stays,
    Rule::DoubleNeg,
    &[],
    |b, o| {
        let n = b.n1(OpKind::Neg, o.a);
        vec![b.n1(OpKind::Neg, n)]
    },
    |b, o| {
        let n = b.n1(OpKind::Not, o.a);
        vec![b.n1(OpKind::Neg, n)]
    }
);

#[test]
fn shift_zero_is_the_operand_for_every_shift() {
    for k in [OpKind::Shl, OpKind::ShrU, OpKind::ShrS] {
        let c = Case::pos(Rule::ShiftZero).left(&[]);
        check(&c, &|b, o| {
            let z = b.k(o.w, 0);
            vec![b.n2(k, o.a, z)]
        });
        let c = Case::neg(Rule::ShiftZero);
        check(&c, &|b, o| {
            let one = b.k(o.w, 1);
            vec![b.n2(k, o.a, one)]
        });
    }
}

// ---- bit moves ---------------------------------------------------------------------------------

unit_case!(
    slice_full_is_the_operand,
    a_partial_slice_stays,
    Rule::SliceFull,
    &[],
    |b, o| vec![b.slice(o.a, 0, o.w)],
    |b, o| {
        if o.w < 2 {
            return vec![];
        }
        vec![b.slice(o.a, 0, o.w - 1)]
    }
);

#[test]
fn slice_of_slice_is_one_slice() {
    let c = Case::pos(Rule::SliceOfSlice).from(3).left(&[OpKind::Slice]);
    check(&c, &|b, o| {
        let x = b.slice(o.a, 1, o.w - 1);
        vec![b.slice(x, 1, o.w - 2)]
    });
    let c = Case::neg(Rule::SliceOfSlice).from(2);
    check(&c, &|b, o| vec![b.slice(o.a, 1, o.w - 1)]);
}

#[test]
fn slice_of_concat_takes_the_part_or_a_smaller_concat() {
    let c = Case::pos(Rule::SliceOfConcat).left(&[]);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Concat, o.a, o.b);
        vec![b.slice(x, 0, o.w), b.slice(x, o.w, o.w)]
    });
    let c = Case::pos(Rule::SliceOfConcat).from(2);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Concat, o.a, o.b);
        vec![b.slice(x, 1, o.w)]
    });
    let c = Case::neg(Rule::SliceOfConcat);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::And, o.a, o.b);
        vec![b.slice(x, 0, 1)]
    });
}

#[test]
fn slice_of_zext_takes_the_operand_or_zero() {
    let c = Case::pos(Rule::SliceOfZext);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Zext, o.a, o.w + 3);
        vec![b.slice(x, 0, o.w), b.slice(x, o.w, 3)]
    });
    // A slice over the edge of the operand has bits of both: not rewritten.
    let c = Case::neg(Rule::SliceOfZext).left(&[OpKind::Slice, OpKind::Zext]);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Zext, o.a, o.w + 3);
        vec![b.slice(x, 0, o.w + 1)]
    });
}

#[test]
fn slice_of_sext_takes_the_operand_or_the_sign() {
    let c = Case::pos(Rule::SliceOfSext);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Sext, o.a, o.w + 3);
        vec![b.slice(x, 0, o.w), b.slice(x, o.w, 3)]
    });
    let c = Case::neg(Rule::SliceOfSext).left(&[OpKind::Slice, OpKind::Sext]);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Sext, o.a, o.w + 3);
        vec![b.slice(x, 0, o.w + 1)]
    });
}

#[test]
fn concat_flatten_makes_one_concat() {
    let c = Case::pos(Rule::ConcatFlatten).left(&[OpKind::Concat]);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Concat, o.a, o.b);
        vec![b.n2(OpKind::Concat, x, o.a)]
    });
    let c = Case::neg(Rule::ConcatFlatten);
    check(&c, &|b, o| vec![b.n2(OpKind::Concat, o.a, o.b)]);
}

#[test]
fn concat_adjacent_joins_slices_of_one_value() {
    let c = Case::pos(Rule::ConcatAdjacent).from(2).left(&[]);
    check(&c, &|b, o| {
        let hi = b.slice(o.a, 1, o.w - 1);
        let lo = b.slice(o.a, 0, 1);
        vec![b.n2(OpKind::Concat, hi, lo)]
    });
    // The low part first is a rotation, not a join.
    let c = Case::neg(Rule::ConcatAdjacent).from(2);
    check(&c, &|b, o| {
        let lo = b.slice(o.a, 0, 1);
        let hi = b.slice(o.a, 1, o.w - 1);
        vec![b.n2(OpKind::Concat, lo, hi)]
    });
    // Slices of two values are not one.
    let c = Case::neg(Rule::ConcatAdjacent).from(2);
    check(&c, &|b, o| {
        let hi = b.slice(o.a, 1, o.w - 1);
        let lo = b.slice(o.b, 0, 1);
        vec![b.n2(OpKind::Concat, hi, lo)]
    });
}

#[test]
fn zext_of_zext_is_one_zext() {
    let c = Case::pos(Rule::ZextOfZext).left(&[OpKind::Zext]);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Zext, o.a, o.w + 1);
        vec![b.ext(OpKind::Zext, x, o.w + 3)]
    });
    let c = Case::neg(Rule::ZextOfZext);
    check(&c, &|b, o| vec![b.ext(OpKind::Zext, o.a, o.w + 3)]);
    // A sign extension under a zero extension is not one.
    let c = Case::neg(Rule::ZextOfZext);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Sext, o.a, o.w + 1);
        vec![b.ext(OpKind::Zext, x, o.w + 3)]
    });
}

unit_case!(
    replicate_one_is_the_operand,
    replicate_two_stays,
    Rule::ReplicateOne,
    &[],
    |b, o| vec![b.op(OpSpec::Replicate { a: o.a, count: 1 })],
    |b, o| vec![b.op(OpSpec::Replicate { a: o.a, count: 2 })]
);

// ---- selects -----------------------------------------------------------------------------------

#[test]
fn mux_const_select_takes_an_arm() {
    let c = Case::pos(Rule::MuxConstSelect).left(&[]);
    check(&c, &|b, o| {
        let (one, zero) = (b.k(1, 1), b.k(1, 0));
        vec![b.mux(one, o.a, o.b), b.mux(zero, o.a, o.b)]
    });
    let c = Case::neg(Rule::MuxConstSelect);
    check(&c, &|b, o| vec![b.mux(o.s, o.a, o.b)]);
}

unit_case!(
    mux_same_is_the_arm,
    mux_with_two_arms_stays,
    Rule::MuxSame,
    &[],
    |b, o| vec![b.mux(o.s, o.a, o.a)],
    |b, o| vec![b.mux(o.s, o.a, o.b)]
);
unit_case!(
    mux_bool_is_the_select,
    mux_bool_needs_one_and_zero,
    Rule::MuxBool,
    &[],
    |b, o| {
        let (x, y) = (b.k(1, 1), b.k(1, 0));
        vec![b.mux(o.s, x, y)]
    },
    |b, o| {
        let y = b.k(1, 0);
        vec![b.mux(o.s, o.s, y)]
    }
);
unit_case!(
    mux_not_bool_is_the_inverted_select,
    mux_not_bool_needs_zero_and_one,
    Rule::MuxNotBool,
    &[OpKind::Not],
    |b, o| {
        let (x, y) = (b.k(1, 0), b.k(1, 1));
        vec![b.mux(o.s, x, y)]
    },
    |b, o| {
        let y = b.k(1, 1);
        vec![b.mux(o.s, o.s, y)]
    }
);
unit_case!(
    mux_not_select_swaps_the_arms,
    mux_select_without_not_stays,
    Rule::MuxNotSelect,
    &[OpKind::Mux],
    |b, o| {
        let n = b.n1(OpKind::Not, o.s);
        vec![b.mux(n, o.a, o.b)]
    },
    |b, o| vec![b.mux(o.s, o.a, o.b)]
);

#[test]
fn mux_nested_takes_the_arm_of_the_inner_select() {
    let c = Case::pos(Rule::MuxNested).left(&[OpKind::Mux, OpKind::Xor]);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Xor, o.a, o.b);
        let inner = b.mux(o.s, o.a, o.b);
        vec![b.mux(o.s, inner, x)]
    });
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Xor, o.a, o.b);
        let inner = b.mux(o.s, o.a, o.b);
        vec![b.mux(o.s, x, inner)]
    });
    // Another select inside: both stay.
    let c =
        Case::neg(Rule::MuxNested).left(&[OpKind::Mux, OpKind::Mux, OpKind::Slice, OpKind::Xor]);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Xor, o.a, o.b);
        let s0 = b.slice(o.t, 0, 1);
        let inner = b.mux(s0, o.a, o.b);
        vec![b.mux(o.s, inner, x)]
    });
}

#[test]
fn dontcare_arm_takes_the_other_arm_when_only_the_select_reads_it() {
    let c = Case::pos(Rule::DontcareArm).left(&[]);
    check_matched(
        &c,
        &|b, o| {
            let (d, e) = (b.dc(o.w), b.dc(o.w));
            vec![b.mux(o.s, d, o.a), b.mux(o.s, o.b, e)]
        },
        // The choice that the rewritten side matches: the free value is the other arm.
        Some(&|b, o| vec![b.mux(o.s, o.a, o.a), b.mux(o.s, o.b, o.b)]),
    );
}

#[test]
fn dontcare_arm_needs_the_dontcare_to_have_one_reader() {
    // The free value is shared by its readers: taking it to be `a` for the select would change
    // what the second reader sees.
    let c = Case::neg(Rule::DontcareArm);
    check(&c, &|b, o| {
        let d = b.dc(o.w);
        vec![b.mux(o.s, d, o.a), b.n2(OpKind::Xor, d, o.b)]
    });
}

#[test]
fn onehot_const_takes_the_arm_of_the_set_bit() {
    let c = Case::pos(Rule::OnehotConst).left(&[]).wide(&[8]);
    check(&c, &|b, o| {
        let (s0, s1) = (b.k(2, 1), b.k(2, 2));
        let d = &[o.a, o.b];
        vec![
            b.op(OpSpec::OnehotMux { sel: s0, data: d }),
            b.op(OpSpec::OnehotMux { sel: s1, data: d }),
        ]
    });
}

#[test]
fn onehot_const_needs_exactly_one_constant_bit_and_no_other() {
    // A constant 1 beside a variable bit: the select may have two bits set (a free value).
    let c = Case::neg(Rule::OnehotConst);
    check(&c, &|b, o| {
        let one = b.k(1, 1);
        let sel = b.n2(OpKind::Concat, one, o.s);
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.b],
        })]
    });
    let c = Case::neg(Rule::OnehotConst).wide(&[]);
    check(&c, &|b, o| {
        let sel = b.k(2, 3);
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.b],
        })]
    });
}

// ---- compares ----------------------------------------------------------------------------------

#[test]
fn the_predicates_have_one_canonical_form() {
    for (p, rule, left) in [
        (Pred::Ne, Rule::PredNe, vec![OpKind::Icmp, OpKind::Not]),
        (Pred::Ugt, Rule::PredUgt, vec![OpKind::Icmp]),
        (Pred::Uge, Rule::PredUge, vec![OpKind::Icmp, OpKind::Not]),
        (Pred::Ule, Rule::PredUle, vec![OpKind::Icmp, OpKind::Not]),
        (Pred::Sgt, Rule::PredSgt, vec![OpKind::Icmp]),
        (Pred::Sge, Rule::PredSge, vec![OpKind::Icmp, OpKind::Not]),
        (Pred::Sle, Rule::PredSle, vec![OpKind::Icmp, OpKind::Not]),
    ] {
        let c = Case::pos(rule).left(&left);
        check(&c, &|b, o| vec![b.cmp(p, o.a, o.b)]);
    }
}

#[test]
fn the_canonical_predicates_are_not_rewritten() {
    for (p, rule) in [
        (Pred::Eq, Rule::PredNe),
        (Pred::Ult, Rule::PredUgt),
        (Pred::Ult, Rule::PredUge),
        (Pred::Ult, Rule::PredUle),
        (Pred::Slt, Rule::PredSgt),
        (Pred::Slt, Rule::PredSge),
        (Pred::Slt, Rule::PredSle),
    ] {
        let c = Case::neg(rule).left(&[OpKind::Icmp]);
        check(&c, &|b, o| vec![b.cmp(p, o.a, o.b)]);
    }
}

#[test]
fn all_orderings_of_a_pair_share_one_ult() {
    // The lowering opens one carry chain for the pair.
    let c = Case::pos(Rule::PredUge).left(&[OpKind::Icmp, OpKind::Not]);
    check(&c, &|b, o| {
        vec![
            b.cmp(Pred::Ult, o.a, o.b),
            b.cmp(Pred::Uge, o.a, o.b),
            b.cmp(Pred::Ugt, o.b, o.a),
            b.cmp(Pred::Ule, o.b, o.a),
        ]
    });
}

#[test]
fn cmp_self_is_decided() {
    let c = Case::pos(Rule::CmpSelf).left(&[OpKind::Const, OpKind::Const]);
    check(&c, &|b, o| {
        vec![
            b.cmp(Pred::Eq, o.a, o.a),
            b.cmp(Pred::Ult, o.a, o.a),
            b.cmp(Pred::Slt, o.a, o.a),
            b.cmp(Pred::Uge, o.a, o.a),
        ]
    });
    let c = Case::neg(Rule::CmpSelf);
    check(&c, &|b, o| vec![b.cmp(Pred::Eq, o.a, o.b)]);
}

unit_case!(
    ult_zero_is_false,
    ult_zero_needs_a_zero_bound,
    Rule::UltZero,
    &[OpKind::Const],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.cmp(Pred::Ult, o.a, z)]
    },
    |b, o| vec![b.cmp(Pred::Ult, o.a, o.b)]
);
unit_case!(
    zero_ult_is_not_equal_to_zero,
    zero_ult_needs_a_zero_operand,
    Rule::ZeroUlt,
    &[OpKind::Icmp, OpKind::Not, OpKind::Const],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.cmp(Pred::Ult, z, o.a)]
    },
    |b, o| vec![b.cmp(Pred::Ult, o.b, o.a)]
);
unit_case!(
    ult_one_is_equal_to_zero,
    ult_one_needs_a_bound_of_one,
    Rule::UltOne,
    &[OpKind::Icmp, OpKind::Const],
    |b, o| {
        let x = b.k(o.w, 1);
        vec![b.cmp(Pred::Ult, o.a, x)]
    },
    |b, o| vec![b.cmp(Pred::Ult, o.a, o.b)]
);
unit_case!(
    ones_ult_is_false,
    ones_ult_needs_all_ones,
    Rule::OnesUlt,
    &[OpKind::Const],
    |b, o| {
        let x = b.ones(o.w);
        vec![b.cmp(Pred::Ult, x, o.a)]
    },
    |b, o| vec![b.cmp(Pred::Ult, o.b, o.a)]
);

#[test]
fn ult_ones_is_not_equal_to_ones() {
    let c = Case::pos(Rule::UltOnes)
        .from(2)
        .left(&[OpKind::Icmp, OpKind::Not, OpKind::Const]);
    check(&c, &|b, o| {
        let x = b.ones(o.w);
        vec![b.cmp(Pred::Ult, o.a, x)]
    });
    let c = Case::neg(Rule::UltOnes).from(2);
    check(&c, &|b, o| {
        let x = b.k(o.w, 2);
        vec![b.cmp(Pred::Ult, o.a, x)]
    });
}

#[test]
fn eq_zext_compares_the_operand_or_is_false() {
    let c = Case::pos(Rule::EqZext).left(&[OpKind::Icmp, OpKind::Const]);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Zext, o.a, o.w + 2);
        let k = b.k(o.w + 2, 1);
        vec![b.cmp(Pred::Eq, x, k)]
    });
    let c = Case::pos(Rule::EqZext).left(&[OpKind::Const]);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Zext, o.a, o.w + 2);
        let k = b.k(o.w + 2, 1 << o.w);
        vec![b.cmp(Pred::Eq, x, k)]
    });
    // A sign extension is not a zero extension.
    let c = Case::neg(Rule::EqZext);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Sext, o.a, o.w + 2);
        let k = b.k(o.w + 2, 1 << o.w);
        vec![b.cmp(Pred::Eq, x, k)]
    });
}

#[test]
fn eq_concat_compares_each_part() {
    let c = Case::pos(Rule::EqConcat);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Concat, o.a, o.b);
        let k = b.k(2 * o.w, 1);
        vec![b.cmp(Pred::Eq, x, k)]
    });
}

#[test]
fn eq_concat_needs_a_constant() {
    let c = Case::neg(Rule::EqConcat);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Concat, o.a, o.b);
        let y = b.n2(OpKind::Concat, o.b, o.a);
        vec![b.cmp(Pred::Eq, x, y)]
    });
}

#[test]
fn slt_zero_reads_the_sign_bit() {
    let c = Case::pos(Rule::SltZero);
    check(&c, &|b, o| {
        let z = b.k(o.w, 0);
        vec![b.cmp(Pred::Slt, o.a, z), b.cmp(Pred::Sge, o.a, z)]
    });
}

#[test]
fn sgt_zero_is_not_the_sign_bit() {
    // `a > 0` also needs `a != 0`: it must not become the inverted sign bit.
    let c = Case::neg(Rule::SltZero).left(&[OpKind::Icmp, OpKind::Const]);
    check(&c, &|b, o| {
        let z = b.k(o.w, 0);
        vec![b.cmp(Pred::Sgt, o.a, z)]
    });
    let c = Case::neg(Rule::SltZero);
    check(&c, &|b, o| {
        let z = b.k(o.w, 0);
        vec![b.cmp(Pred::Sle, o.a, z)]
    });
}

#[test]
fn or_eq_ult_is_a_compare_of_the_pair() {
    let c = Case::pos(Rule::OrEqUlt).left(&[OpKind::Icmp, OpKind::Icmp, OpKind::Not, OpKind::Not]);
    check(&c, &|b, o| {
        let e = b.cmp(Pred::Eq, o.a, o.b);
        let l = b.cmp(Pred::Ult, o.a, o.b);
        let g = b.cmp(Pred::Ugt, o.a, o.b);
        let e2 = b.cmp(Pred::Eq, o.b, o.a);
        vec![b.n2(OpKind::Or, e, l), b.n2(OpKind::Or, g, e2)]
    });
    // A compare of another pair is not joined.
    let c = Case::neg(Rule::OrEqUlt);
    check(&c, &|b, o| {
        let e = b.cmp(Pred::Eq, o.a, o.b);
        let n = b.n1(OpKind::Not, o.b);
        let l = b.cmp(Pred::Ult, o.a, n);
        vec![b.n2(OpKind::Or, e, l)]
    });
    // `ne` or a strict order alone is not `ule`.
    let c = Case::neg(Rule::OrEqUlt);
    check(&c, &|b, o| {
        let e = b.cmp(Pred::Ne, o.a, o.b);
        let l = b.cmp(Pred::Ult, o.a, o.b);
        vec![b.n2(OpKind::Or, e, l)]
    });
}

// ---- marks, stability, threads, runner ---------------------------------------------------------

fn tagged_add_zero(tag: Option<u32>) -> (WordIr, WordIr, CanonCounts) {
    let mut b = B::new();
    let a = b.input("a", 4);
    let z = b.k(4, 0);
    let op =
        b.ir.add_op(
            b.m,
            OpSpec::Nary {
                kind: OpKind::Add,
                args: &[a, z],
            },
            tag.map(DpRegionId::new),
            None,
        )
        .unwrap();
    let x = value(&b.ir, op);
    b.out("x", x);
    let (after, counts) = run(&b.ir);
    (b.ir, after, counts)
}

#[test]
fn an_op_with_a_tag_is_neither_rewritten_nor_killed() {
    let (_, after, counts) = tagged_add_zero(None);
    assert_eq!(counts.stats.count(Rule::AddZero), 1);
    assert!(!kinds(&after).contains(&OpKind::Add));
    let (before, after, counts) = tagged_add_zero(Some(3));
    assert_eq!(counts.stats.count(Rule::AddZero), 0);
    assert!(after.content_eq(&before));
    let add = after
        .ops_of(after.modules()[0])
        .into_iter()
        .find(|o| after.op_kind(*o) == OpKind::Add)
        .unwrap();
    assert_eq!(after.op_dp_region(add), Some(DpRegionId::new(3)));
}

#[test]
fn a_tagged_op_that_loses_its_readers_stays() {
    // `and(x, 0)` is 0: the tagged add under it has no reader any more, and keeps its mark.
    let mut b = B::new();
    let a = b.input("a", 4);
    let c = b.input("b", 4);
    let op =
        b.ir.add_op(
            b.m,
            OpSpec::Nary {
                kind: OpKind::Add,
                args: &[a, c],
            },
            Some(DpRegionId::new(3)),
            None,
        )
        .unwrap();
    let x = value(&b.ir, op);
    let z = b.k(4, 0);
    let y = b.n2(OpKind::And, x, z);
    b.out("y", y);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.stats.count(Rule::AndZero), 1);
    let add = after
        .ops_of(after.modules()[0])
        .into_iter()
        .find(|o| after.op_kind(*o) == OpKind::Add)
        .expect("the tagged add is alive");
    assert_eq!(after.op_dp_region(add), Some(DpRegionId::new(3)));
}

#[test]
fn rules_do_not_see_through_a_tagged_op() {
    // `slice(concat)` of a tagged concat is left alone.
    let mut b = B::new();
    let a = b.input("a", 4);
    let c = b.input("b", 4);
    let op =
        b.ir.add_op(
            b.m,
            OpSpec::Nary {
                kind: OpKind::Concat,
                args: &[a, c],
            },
            Some(DpRegionId::new(1)),
            None,
        )
        .unwrap();
    let x = value(&b.ir, op);
    let y = b.slice(x, 0, 4);
    b.out("y", y);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.stats.count(Rule::SliceOfConcat), 0);
    assert!(after.content_eq(&b.ir));
}

#[test]
fn an_array_read_is_neither_folded_nor_loses_its_flag() {
    let mut b = B::new();
    let a = b.input("a", 4);
    let c = b.input("b", 4);
    let sel = b.k(2, 1);
    let op =
        b.ir.add_op(b.m, OpSpec::OnehotMux { sel, data: &[a, c] }, None, None)
            .unwrap();
    b.ir.set_array_read(op).unwrap();
    let x = value(&b.ir, op);
    b.out("x", x);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.stats.count(Rule::OnehotConst), 0);
    let mux = after
        .ops_of(after.modules()[0])
        .into_iter()
        .find(|o| after.op_kind(*o) == OpKind::OnehotMux)
        .unwrap();
    assert!(after.is_array_read(mux));
}

/// A module that fires many rules, in one chain.
fn busy() -> WordIr {
    let mut b = B::new();
    let a = b.input("a", 6);
    let c = b.input("b", 6);
    let s = b.input("s", 1);
    let z = b.k(6, 0);
    let ones = b.ones(6);
    let x = b.n2(OpKind::Add, a, z);
    let y = b.n2(OpKind::And, c, ones);
    let n = b.n1(OpKind::Not, s);
    let m = b.mux(n, x, y);
    let g = b.cmp(Pred::Uge, m, c);
    let e = b.cmp(Pred::Eq, m, c);
    let l = b.cmp(Pred::Ult, m, c);
    let o = b.n2(OpKind::Or, e, l);
    let cat = b.n2(OpKind::Concat, a, c);
    let sl = b.slice(cat, 3, 6);
    b.out("g", g);
    b.out("o", o);
    b.out("sl", sl);
    b.ir
}

#[test]
fn a_second_run_changes_nothing() {
    let ir = busy();
    let (once, c1) = run(&ir);
    assert!(c1.stats.total() > 5, "{}", c1.stats.total());
    let (twice, c2) = run(&once);
    assert_eq!(c2.stats.total(), 0, "{:?}", c2.stats);
    assert_eq!((c2.added, c2.killed), (0, 0));
    assert!(sc_word::text::structurally_equal(&once, &twice));
    verified(&once);
}

#[test]
fn a_value_on_a_word_cycle_and_its_readers_are_left_alone() {
    // `w = concat(not(w[0]), i)`: a cycle of words, not of bits, as in the test of the numbering.
    let mut b = B::new();
    let i = b.input("i", 1);
    let z = b.k(1, 0);
    let w = b.n2(OpKind::Concat, z, i);
    let l = b.slice(w, 0, 1);
    let n = b.n1(OpKind::Not, l);
    b.ir.set_arg(b.ir.value_op(w), 0, n).unwrap();
    let dn = b.n1(OpKind::Not, n);
    // A fold away from the cycle.
    let zz = b.k(1, 0);
    let f = b.n2(OpKind::Or, i, zz);
    b.out("dn", dn);
    b.out("f", f);
    let (after, counts) = run(&b.ir);
    assert!(counts.stats.cyclic >= 4, "{}", counts.stats.cyclic);
    assert_eq!(counts.stats.count(Rule::OrZero), 1);
    assert_eq!(counts.stats.count(Rule::DoubleNot), 0);
    for k in [OpKind::Concat, OpKind::Slice, OpKind::Not] {
        assert!(kinds(&after).contains(&k), "{k:?}");
    }
}

fn many_modules() -> WordIr {
    let mut ir = WordIr::new();
    for k in 0..12u32 {
        let m = ir.add_module(&format!("m{k}")).unwrap();
        let mut b = B { ir, m };
        let a = b.input("a", 6);
        let c = b.input("b", 6);
        let z = b.k(6, 0);
        let mut acc = a;
        for j in 0..(5 + 40 * k) {
            let x = b.n2(OpKind::Add, acc, z);
            let y = b.cmp(Pred::Ugt, x, c);
            let n = b.n1(OpKind::Not, y);
            let e = b.op(OpSpec::Ext {
                kind: OpKind::Zext,
                a: n,
                width: 6,
            });
            acc = b.n2(OpKind::Xor, e, x);
            if j % 3 == 0 {
                acc = b.n2(OpKind::Or, acc, a);
            }
        }
        b.out("o", acc);
        ir = b.ir;
    }
    ir
}

#[test]
fn the_result_is_the_same_at_any_thread_count() {
    let ir = many_modules();
    let one = sc_kernel::run_at(1, || run(&ir)).unwrap();
    for threads in [8, 16] {
        let n = sc_kernel::run_at(threads, || run(&ir)).unwrap();
        assert_eq!(n.1, one.1, "{threads} threads");
        assert!(
            sc_word::text::structurally_equal(&n.0, &one.0),
            "{threads} threads"
        );
    }
    assert!(one.1.stats.total() > 0);
}

#[test]
fn the_pass_runs_through_the_runner_and_its_self_check() {
    let ir = many_modules();
    let mut env = Env::default();
    for d in SynthKnobs::defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "canonicalise".into();
    env.seed = 1;
    let mut s = WordSubject {
        ir: ir.clone(),
        regions: regions(),
        onehot_conflicts: 1000,
    };
    let mut pass = Canonicalise::default();
    run_pass(&mut env, &mut pass, &mut s, &WordRefinement).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(pass.counts.stats.total() > 0);
    let (direct, counts) = run(&ir);
    assert_eq!(pass.counts, counts);
    assert!(sc_word::text::structurally_equal(&s.ir, &direct));
}

#[test]
fn a_fold_that_drops_an_adder_is_counted() {
    let mut b = B::new();
    let a = b.input("a", 4);
    let z = b.k(4, 0);
    let x = b.n2(OpKind::Sub, a, a);
    let y = b.n2(OpKind::Add, a, z);
    b.out("x", x);
    b.out("y", y);
    let (_, counts) = run(&b.ir);
    assert_eq!(counts.arith_removed(), 2);
}

#[test]
fn every_rule_has_a_name_and_an_entry() {
    let mut names: Vec<&str> = Rule::ALL.iter().map(|r| r.name()).collect();
    names.sort_unstable();
    let n = names.len();
    names.dedup();
    assert_eq!(names.len(), n);
}

#[test]
fn an_op_that_a_fold_made_unread_goes_with_the_new_op_it_was_replaced_by() {
    // `uge(a, b)` is replaced by a new `not` of an `ult`, and `and(.., 0)` then reads nothing:
    // no new op is made for the dead value, and its replacement is not recorded.
    for w in [2, 8, 64] {
        let mut b = B::new();
        let a = b.input("a", w);
        let c = b.input("b", w);
        // A new op of another width comes first, so a stray reference to the first new op shows.
        let cat = b.n2(OpKind::Concat, a, c);
        let part = b.slice(cat, 1, w);
        let g = b.cmp(Pred::Uge, a, c);
        let z = b.k(1, 0);
        let y = b.n2(OpKind::And, g, z);
        b.out("y", y);
        b.out("part", part);
        let (after, counts) = run(&b.ir);
        assert_eq!(counts.stats.count(Rule::AndZero), 1);
        verified(&after);
    }
}

/// Every op that reads in the same cycle comes after the combinational ops it reads.
fn assert_operands_precede(ir: &WordIr, what: &str) {
    for m in ir.modules() {
        let ops = ir.ops_of(m);
        let pos: std::collections::HashMap<u32, usize> = ops
            .iter()
            .enumerate()
            .flat_map(|(i, o)| ir.op_results(*o).map(move |r| (r, i)))
            .collect();
        for (i, op) in ops.iter().enumerate() {
            if matches!(
                ir.op_kind(*op),
                OpKind::Reg | OpKind::Latch | OpKind::ClockGate | OpKind::Inst | OpKind::Output
            ) {
                // An output port is a row that the verifier keeps in place.
                continue;
            }
            for a in ir.op_args(*op) {
                let p = ops[pos[&a.raw()]];
                if !matches!(
                    ir.op_kind(p),
                    OpKind::Reg
                        | OpKind::Latch
                        | OpKind::ClockGate
                        | OpKind::Inst
                        | OpKind::Input
                        | OpKind::DontCare
                ) {
                    assert!(pos[&a.raw()] < i, "{what}: {op} reads {a} of a later op");
                }
            }
        }
    }
}

#[test]
fn the_ops_that_a_rule_adds_come_before_their_readers() {
    // `uge(a, b)` becomes `not(ult(a, b))`: two new ops that the output and a register read.
    for w in [2u32, 8] {
        let mut b = B::new();
        let clk = b.input("clk", 1);
        let a = b.input("a", w);
        let c = b.input("b", w);
        let g = b.cmp(Pred::Uge, a, c);
        let n = b.n1(OpKind::Not, g);
        let r = b.op(OpSpec::Reg {
            name: "q",
            clk,
            d: n,
            en: None,
            reset: None,
        });
        b.out("g", g);
        b.out("q", r);
        let (after, counts) = run(&b.ir);
        assert!(counts.added > 0);
        assert_operands_precede(&after, "after canonicalise");
        verified(&after);
    }
    let (after, _) = run(&busy());
    assert_operands_precede(&after, "busy");
}
