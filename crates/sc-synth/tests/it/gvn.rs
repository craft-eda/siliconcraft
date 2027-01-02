//! Value numbering of the Word IR (`gvn`): one unit test for each rule of the key
//! (a duplicate merges, commuted operands merge, a different mark or attribute does not, the ops
//! without a key never merge). Each rule is exhaustive with the reference evaluator at widths 1
//! to 4 and proved by SAT on the lowered circuits at wider widths. The merge has no side
//! condition, so the golden lowering (which fixes each free value the same way for equal ops)
//! is a valid oracle for it; a rule with a side condition would need the free values as inputs.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b are operands, s a select, t a one-hot select, w a width"
)]

use craft_bit::name_key;
use craft_core::id::DpRegionId;
use craft_kernel::{Env, Job};
use craft_pass::run_pass;
use craft_sat::{BatSolver, Budget};
use craft_word::{
    Bits, Evaluator, OpId, OpKind, OpSpec, Pred, ValueId, WModuleId, WordIr, number_module, refines,
};
use sc_check::{CheckOpts, OutStatus, check_comb, comb_cut, pair};
use sc_synth::{Gvn, LowerOpts, NumberingCounts, WordRefinement, WordSubject, gvn, lower};

use crate::common::fixture::{libs, match_lib};

fn regions() -> craft_db::DpRegionTable {
    let mut db = craft_db::Db::new();
    let mut t = db.begin();
    t.add_dp_region("r0");
    let _ = t.commit("regions");
    db.snapshot().design.dp_regions.clone()
}

// ---- building ---------------------------------------------------------------------------------

struct B {
    ir: WordIr,
    m: WModuleId,
    inputs: Vec<(ValueId, u32)>,
}

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

impl B {
    fn new() -> B {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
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

    fn out(&mut self, name: &str, v: ValueId) {
        self.ir
            .add_op(self.m, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }

    fn make(&mut self, spec: OpSpec<'_>, tag: Option<DpRegionId>) -> ValueId {
        let op = self.ir.add_op(self.m, spec, tag, None).unwrap();
        value(&self.ir, op)
    }

    fn op(&mut self, spec: OpSpec<'_>) -> ValueId {
        self.make(spec, None)
    }

    fn nary(&mut self, kind: OpKind, args: &[ValueId]) -> ValueId {
        self.op(OpSpec::Nary { kind, args })
    }

    fn icmp(&mut self, pred: Pred, a: ValueId, b: ValueId) -> ValueId {
        self.op(OpSpec::Icmp { pred, a, b })
    }

    fn konst(&mut self, width: u32, v: u64) -> ValueId {
        let bits = Bits::from_u64(width, v).unwrap();
        self.op(OpSpec::Const(&bits))
    }
}

/// The operands of a case: `a` and `b` of the width under test, `s` of one bit, `t` of two.
struct Ops {
    a: ValueId,
    b: ValueId,
    s: ValueId,
    t: ValueId,
}

/// A module with a pair of values built by `f`, both read by an output each.
fn pair_of(w: u32, f: &dyn Fn(&mut B, &Ops) -> (ValueId, ValueId)) -> B {
    let mut b = B::new();
    let o = Ops {
        a: b.input("a", w),
        b: b.input("b", w),
        s: b.input("s", 1),
        t: b.input("t", 2),
    };
    let (x, y) = f(&mut b, &o);
    b.out("x", x);
    b.out("y", y);
    b
}

fn outputs(ir: &WordIr) -> Vec<ValueId> {
    ir.ops_of(ir.modules()[0])
        .into_iter()
        .filter(|op| ir.op_kind(*op) == OpKind::Output)
        .map(|op| ir.op_args(op)[0])
        .collect()
}

fn live(ir: &WordIr) -> usize {
    ir.ops_of(ir.modules()[0]).len()
}

fn run(ir: &WordIr) -> (WordIr, NumberingCounts) {
    gvn(ir).unwrap_or_else(|d| panic!("{d:#?}"))
}

// ---- the two proofs ---------------------------------------------------------------------------

/// Every value of the inputs: each output after the pass refines the output before it.
fn exhaustive(before: &WordIr, after: &WordIr, inputs: &[(ValueId, u32)]) {
    let eb = Evaluator::new(before, before.modules()[0]).unwrap();
    let ea = Evaluator::new(after, after.modules()[0]).unwrap();
    let (ob, oa) = (outputs(before), outputs(after));
    let bits: u32 = inputs.iter().map(|(_, w)| *w).sum();
    assert!(bits <= 14, "{bits} input bits");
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
}

/// The two modules lowered and proved equal output by output.
fn proved_equal(before: &WordIr, after: &WordIr) {
    let lb = lower(before, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let la = lower(after, libs(), match_lib(), &LowerOpts::default()).unwrap();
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
    assert!(
        report.outputs.len() >= 2,
        "{} outputs",
        report.outputs.len()
    );
    for (point, status) in &report.outputs {
        assert_eq!(status, &OutStatus::Equal, "{point:?}");
    }
}

/// The rule at widths 1 to 4 (exhaustive) and at `wide` (SAT): `merged` ops go at every width,
/// and what is left is the same function.
fn rule(merged: u32, wide: &[u32], f: &dyn Fn(&mut B, &Ops) -> (ValueId, ValueId)) {
    for w in (1..=4).chain(wide.iter().copied()) {
        let b = pair_of(w, f);
        let (after, counts) = run(&b.ir);
        assert_eq!(counts.merged, merged, "width {w}");
        assert_eq!(live(&after), live(&b.ir) - merged as usize, "width {w}");
        if w <= 4 {
            exhaustive(&b.ir, &after, &b.inputs);
        } else {
            proved_equal(&b.ir, &after);
        }
    }
}

const WIDE: &[u32] = &[8, 16];

// ---- a duplicate merges ------------------------------------------------------------------------

macro_rules! duplicate {
    ($name:ident, $kind:expr) => {
        #[test]
        fn $name() {
            rule(1, WIDE, &|b, o| {
                (b.nary($kind, &[o.a, o.b]), b.nary($kind, &[o.a, o.b]))
            });
        }
    };
}

duplicate!(a_duplicate_and_merges, OpKind::And);
duplicate!(a_duplicate_or_merges, OpKind::Or);
duplicate!(a_duplicate_xor_merges, OpKind::Xor);
duplicate!(a_duplicate_add_merges, OpKind::Add);
duplicate!(a_duplicate_sub_merges, OpKind::Sub);
duplicate!(a_duplicate_divu_merges, OpKind::DivU);
duplicate!(a_duplicate_divs_merges, OpKind::DivS);
duplicate!(a_duplicate_modu_merges, OpKind::ModU);
duplicate!(a_duplicate_mods_merges, OpKind::ModS);
duplicate!(a_duplicate_shl_merges, OpKind::Shl);
duplicate!(a_duplicate_shru_merges, OpKind::ShrU);
duplicate!(a_duplicate_shrs_merges, OpKind::ShrS);
duplicate!(a_duplicate_concat_merges, OpKind::Concat);

#[test]
fn a_duplicate_mul_merges() {
    rule(1, &[8], &|b, o| {
        (
            b.nary(OpKind::Mul, &[o.a, o.b]),
            b.nary(OpKind::Mul, &[o.a, o.b]),
        )
    });
}

macro_rules! unary {
    ($name:ident, $kind:expr) => {
        #[test]
        fn $name() {
            rule(1, WIDE, &|b, o| {
                (b.nary($kind, &[o.a]), b.nary($kind, &[o.a]))
            });
        }
    };
}

unary!(a_duplicate_not_merges, OpKind::Not);
unary!(a_duplicate_neg_merges, OpKind::Neg);
unary!(a_duplicate_and_r_merges, OpKind::AndR);
unary!(a_duplicate_or_r_merges, OpKind::OrR);
unary!(a_duplicate_xor_r_merges, OpKind::XorR);

#[test]
fn a_duplicate_icmp_merges_for_every_predicate() {
    for p in [
        Pred::Eq,
        Pred::Ne,
        Pred::Ult,
        Pred::Ule,
        Pred::Ugt,
        Pred::Uge,
        Pred::Slt,
        Pred::Sle,
        Pred::Sgt,
        Pred::Sge,
    ] {
        rule(1, WIDE, &|b, o| (b.icmp(p, o.a, o.b), b.icmp(p, o.a, o.b)));
    }
}

#[test]
fn a_duplicate_extract_zext_sext_and_replicate_merge() {
    rule(1, WIDE, &|b, o| {
        let s = |b: &mut B| {
            b.op(OpSpec::Extract {
                a: o.a,
                low: 0,
                width: 1,
            })
        };
        (s(b), s(b))
    });
    for kind in [OpKind::Zext, OpKind::Sext] {
        rule(1, WIDE, &|b, o| {
            let w = b.ir.value_width(o.a) + 2;
            let e = |b: &mut B| {
                b.op(OpSpec::Ext {
                    kind,
                    a: o.a,
                    width: w,
                })
            };
            (e(b), e(b))
        });
    }
    rule(1, WIDE, &|b, o| {
        let r = |b: &mut B| b.op(OpSpec::Replicate { a: o.a, count: 3 });
        (r(b), r(b))
    });
}

#[test]
fn a_duplicate_mux_and_onehot_mux_merge() {
    rule(1, WIDE, &|b, o| {
        let m = |b: &mut B| {
            b.op(OpSpec::Mux {
                sel: o.s,
                t: o.a,
                f: o.b,
            })
        };
        (m(b), m(b))
    });
    rule(1, WIDE, &|b, o| {
        let m = |b: &mut B| {
            b.op(OpSpec::OnehotMux {
                sel: o.t,
                data: &[o.a, o.b],
            })
        };
        (m(b), m(b))
    });
}

#[test]
fn a_different_attribute_width_or_kind_does_not_merge() {
    // Different attributes: extracts of other bits, replications of another count.
    rule(0, WIDE, &|b, o| {
        let w = b.ir.value_width(o.a);
        let x = b.op(OpSpec::Extract {
            a: o.a,
            low: 0,
            width: 1,
        });
        if w == 1 {
            // One bit only: the other value is its complement.
            return (x, b.nary(OpKind::Not, &[x]));
        }
        let y = b.op(OpSpec::Extract {
            a: o.a,
            low: w - 1,
            width: 1,
        });
        (x, y)
    });
    rule(0, WIDE, &|b, o| {
        (
            b.op(OpSpec::Replicate { a: o.a, count: 2 }),
            b.op(OpSpec::Replicate { a: o.a, count: 3 }),
        )
    });
    // The same operand, extended to another width.
    rule(0, WIDE, &|b, o| {
        let w = b.ir.value_width(o.a);
        (
            b.op(OpSpec::Ext {
                kind: OpKind::Zext,
                a: o.a,
                width: w + 1,
            }),
            b.op(OpSpec::Ext {
                kind: OpKind::Zext,
                a: o.a,
                width: w + 2,
            }),
        )
    });
    // Another kind with the same operands.
    rule(0, WIDE, &|b, o| {
        (
            b.nary(OpKind::And, &[o.a, o.b]),
            b.nary(OpKind::Or, &[o.a, o.b]),
        )
    });
    rule(0, WIDE, &|b, o| {
        (
            b.op(OpSpec::Ext {
                kind: OpKind::Zext,
                a: o.a,
                width: b.ir.value_width(o.a) + 1,
            }),
            b.op(OpSpec::Ext {
                kind: OpKind::Sext,
                a: o.a,
                width: b.ir.value_width(o.a) + 1,
            }),
        )
    });
}

// ---- commuted operands merge -------------------------------------------------------------------

macro_rules! commuted {
    ($name:ident, $kind:expr) => {
        #[test]
        fn $name() {
            rule(1, WIDE, &|b, o| {
                (b.nary($kind, &[o.a, o.b]), b.nary($kind, &[o.b, o.a]))
            });
        }
    };
}

commuted!(commuted_and_merges, OpKind::And);
commuted!(commuted_or_merges, OpKind::Or);
commuted!(commuted_xor_merges, OpKind::Xor);
commuted!(commuted_add_merges, OpKind::Add);

#[test]
fn commuted_mul_merges() {
    rule(1, &[8], &|b, o| {
        (
            b.nary(OpKind::Mul, &[o.a, o.b]),
            b.nary(OpKind::Mul, &[o.b, o.a]),
        )
    });
}

#[test]
fn commuted_eq_and_ne_merge() {
    for p in [Pred::Eq, Pred::Ne] {
        rule(1, WIDE, &|b, o| (b.icmp(p, o.a, o.b), b.icmp(p, o.b, o.a)));
    }
}

#[test]
fn commuted_operands_of_a_sum_of_three_merge() {
    rule(1, WIDE, &|b, o| {
        let c = o.a;
        (
            b.nary(OpKind::Add, &[o.a, o.b, c]),
            b.nary(OpKind::Add, &[c, o.a, o.b]),
        )
    });
}

#[test]
fn a_mirrored_compare_merges() {
    for (p, mirror) in [
        (Pred::Ugt, Pred::Ult),
        (Pred::Uge, Pred::Ule),
        (Pred::Sgt, Pred::Slt),
        (Pred::Sge, Pred::Sle),
        (Pred::Ult, Pred::Ugt),
        (Pred::Ule, Pred::Uge),
        (Pred::Slt, Pred::Sgt),
        (Pred::Sle, Pred::Sge),
    ] {
        rule(1, WIDE, &|b, o| {
            (b.icmp(p, o.a, o.b), b.icmp(mirror, o.b, o.a))
        });
    }
}

// ---- what does not merge -----------------------------------------------------------------------

macro_rules! ordered {
    ($name:ident, $kind:expr) => {
        #[test]
        fn $name() {
            // Not commutative: swapped operands are another value.
            rule(0, WIDE, &|b, o| {
                (b.nary($kind, &[o.a, o.b]), b.nary($kind, &[o.b, o.a]))
            });
        }
    };
}

ordered!(swapped_sub_does_not_merge, OpKind::Sub);
ordered!(swapped_divu_does_not_merge, OpKind::DivU);
ordered!(swapped_divs_does_not_merge, OpKind::DivS);
ordered!(swapped_modu_does_not_merge, OpKind::ModU);
ordered!(swapped_mods_does_not_merge, OpKind::ModS);
ordered!(swapped_shl_does_not_merge, OpKind::Shl);
ordered!(swapped_shru_does_not_merge, OpKind::ShrU);
ordered!(swapped_shrs_does_not_merge, OpKind::ShrS);
ordered!(swapped_concat_does_not_merge, OpKind::Concat);

#[test]
fn a_compare_and_its_swap_do_not_merge_unless_they_mirror() {
    for p in [
        Pred::Ult,
        Pred::Ule,
        Pred::Ugt,
        Pred::Uge,
        Pred::Slt,
        Pred::Sle,
        Pred::Sgt,
        Pred::Sge,
    ] {
        rule(0, WIDE, &|b, o| (b.icmp(p, o.a, o.b), b.icmp(p, o.b, o.a)));
    }
    // A compare and its complement are two values.
    rule(0, WIDE, &|b, o| {
        (b.icmp(Pred::Ult, o.a, o.b), b.icmp(Pred::Uge, o.a, o.b))
    });
}

#[test]
fn a_select_with_swapped_data_does_not_merge() {
    rule(0, WIDE, &|b, o| {
        (
            b.op(OpSpec::Mux {
                sel: o.s,
                t: o.a,
                f: o.b,
            }),
            b.op(OpSpec::Mux {
                sel: o.s,
                t: o.b,
                f: o.a,
            }),
        )
    });
    rule(0, WIDE, &|b, o| {
        (
            b.op(OpSpec::OnehotMux {
                sel: o.t,
                data: &[o.a, o.b],
            }),
            b.op(OpSpec::OnehotMux {
                sel: o.t,
                data: &[o.b, o.a],
            }),
        )
    });
}

#[test]
fn two_constants_with_equal_bits_merge_whatever_their_pool_range() {
    rule(1, WIDE, &|b, _| {
        let w = 3;
        (b.konst(w, 5), b.konst(w, 5))
    });
    // Another value or another width is another constant.
    rule(0, WIDE, &|b, _| (b.konst(3, 5), b.konst(3, 4)));
    rule(0, WIDE, &|b, _| (b.konst(3, 1), b.konst(4, 1)));
}

#[test]
fn a_constant_wider_than_a_word_merges_by_all_its_words() {
    let mut b = B::new();
    let mut words = vec![7u32, 0, 1];
    let w1 = Bits::from_words(70, &words).unwrap();
    words[1] = 1;
    let w2 = Bits::from_words(70, &words).unwrap();
    let x = b.op(OpSpec::Const(&w1));
    let y = b.op(OpSpec::Const(&w1));
    let z = b.op(OpSpec::Const(&w2));
    for (n, v) in [("x", x), ("y", y), ("z", z)] {
        b.out(n, v);
    }
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.merged, 1);
    assert_eq!(live(&after), live(&b.ir) - 1);
}

// ---- the ops without a key ---------------------------------------------------------------------

fn nothing_merges(mut b: B) {
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.merged, 0);
    assert!(after.content_eq(&b.ir));
    b.inputs.clear();
}

#[test]
fn two_undefs_are_two_free_choices() {
    let mut b = B::new();
    let x = b.op(OpSpec::Undef { width: 3 });
    let y = b.op(OpSpec::Undef { width: 3 });
    b.out("x", x);
    b.out("y", y);
    nothing_merges(b);
}

#[test]
fn two_tristate_drivers_do_not_merge() {
    let mut b = B::new();
    let en = b.input("en", 1);
    let d = b.input("d", 3);
    let x = b.op(OpSpec::Tristate { en, data: d });
    let y = b.op(OpSpec::Tristate { en, data: d });
    b.out("x", x);
    b.out("y", y);
    nothing_merges(b);
}

/// A module with a memory, two equal read ports and two equal write ports (so equal that a key
/// would merge them: the second port is the one that wins, so they are two ops).
fn memory_module() -> B {
    let mut b = B::new();
    let clk = b.input("clk", 1);
    let a = b.input("a", 2);
    let en = b.input("en", 1);
    let d = b.input("d", 3);
    let k = b.input("k", 3);
    let mem = b.op(OpSpec::Memory {
        name: "m[0:3][2:0]",
        rows: 4,
        width: 3,
    });
    for priority in 0..2 {
        b.op(OpSpec::WritePort {
            mem,
            clk,
            addr: a,
            en,
            data: d,
            mask: k,
            priority,
        });
    }
    let r0 = b.op(OpSpec::ReadPort { mem, addr: a });
    let r1 = b.op(OpSpec::ReadPort { mem, addr: a });
    b.out("r0", r0);
    b.out("r1", r1);
    b
}

#[test]
fn write_ports_and_memories_do_not_merge_and_equal_read_ports_do() {
    let b = memory_module();
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.merged, 1, "the second read port is the first");
    let kinds: Vec<OpKind> = after
        .ops_of(after.modules()[0])
        .into_iter()
        .map(|o| after.op_kind(o))
        .collect();
    assert_eq!(
        kinds.iter().filter(|k| **k == OpKind::WritePort).count(),
        2,
        "the two write ports stay: their order is the priority"
    );
    assert_eq!(kinds.iter().filter(|k| **k == OpKind::ReadPort).count(), 1);
    // Two memories of one shape do not merge, and a read port of each stays.
    let mut b = memory_module();
    let n = b.op(OpSpec::Memory {
        name: "n[0:3][2:0]",
        rows: 4,
        width: 3,
    });
    let a = b.input("a2", 2);
    let r2 = b.op(OpSpec::ReadPort { mem: n, addr: a });
    b.out("r2", r2);
    let (after, _) = run(&b.ir);
    let reads = after
        .ops_of(after.modules()[0])
        .into_iter()
        .filter(|o| after.op_kind(*o) == OpKind::ReadPort)
        .count();
    assert_eq!(reads, 2);
}

#[test]
fn state_ops_with_the_same_operands_do_not_merge() {
    let mut b = B::new();
    let clk = b.input("clk", 1);
    let en = b.input("en", 1);
    let d = b.input("d", 3);
    let r0 = b.op(OpSpec::Reg {
        name: "r0[2:0]",
        clk,
        d,
        en: None,
        reset: None,
    });
    let r1 = b.op(OpSpec::Reg {
        name: "r1[2:0]",
        clk,
        d,
        en: None,
        reset: None,
    });
    let l0 = b.op(OpSpec::Latch {
        name: "l0[2:0]",
        en,
        d,
    });
    let l1 = b.op(OpSpec::Latch {
        name: "l1[2:0]",
        en,
        d,
    });
    let g0 = b.op(OpSpec::ClockGate {
        name: "g0",
        clk,
        en,
        te: en,
    });
    let g1 = b.op(OpSpec::ClockGate {
        name: "g1",
        clk,
        en,
        te: en,
    });
    for (n, v) in [
        ("r0", r0),
        ("r1", r1),
        ("l0", l0),
        ("l1", l1),
        ("g0", g0),
        ("g1", g1),
    ] {
        b.out(n, v);
    }
    nothing_merges(b);
}

#[test]
fn two_instances_of_one_module_do_not_merge() {
    let mut ir = WordIr::new();
    let callee = ir.add_module("leaf").unwrap();
    let i = ir
        .add_op(
            callee,
            OpSpec::Input {
                name: "i",
                width: 2,
            },
            None,
            None,
        )
        .unwrap();
    let iv = value(&ir, i);
    ir.add_op(
        callee,
        OpSpec::Output {
            name: "o",
            value: iv,
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let a = ir
        .add_op(
            top,
            OpSpec::Input {
                name: "a",
                width: 2,
            },
            None,
            None,
        )
        .unwrap();
    let a = value(&ir, a);
    let u0 = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee,
                name: "u0",
                args: &[a],
            },
            None,
            None,
        )
        .unwrap();
    let u1 = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee,
                name: "u1",
                args: &[a],
            },
            None,
            None,
        )
        .unwrap();
    for (n, u) in [("x", u0), ("y", u1)] {
        let v = value(&ir, u);
        ir.add_op(top, OpSpec::Output { name: n, value: v }, None, None)
            .unwrap();
    }
    let (after, counts) = run(&ir);
    assert_eq!(counts.merged, 0);
    assert!(after.content_eq(&ir));
}

// ---- the marks ---------------------------------------------------------------------------------

fn tagged_pair(t0: Option<u32>, t1: Option<u32>) -> (WordIr, WordIr, NumberingCounts) {
    let mut b = B::new();
    let a = b.input("a", 4);
    let c = b.input("b", 4);
    let x = b.make(
        OpSpec::Nary {
            kind: OpKind::Add,
            args: &[a, c],
        },
        t0.map(DpRegionId::new),
    );
    let y = b.make(
        OpSpec::Nary {
            kind: OpKind::Add,
            args: &[c, a],
        },
        t1.map(DpRegionId::new),
    );
    b.out("x", x);
    b.out("y", y);
    let (after, counts) = run(&b.ir);
    (b.ir, after, counts)
}

#[test]
fn two_ops_with_the_same_tag_merge_and_the_survivor_keeps_it() {
    let (_, after, counts) = tagged_pair(Some(3), Some(3));
    assert_eq!(counts.merged, 1);
    let adds: Vec<OpId> = after
        .ops_of(after.modules()[0])
        .into_iter()
        .filter(|o| after.op_kind(*o) == OpKind::Add)
        .collect();
    assert_eq!(adds.len(), 1);
    assert_eq!(after.op_dp_region(adds[0]), Some(DpRegionId::new(3)));
}

#[test]
fn ops_with_different_tags_or_one_tag_do_not_merge() {
    for (t0, t1) in [(Some(3), Some(4)), (Some(3), None), (None, Some(3))] {
        let (before, after, counts) = tagged_pair(t0, t1);
        assert_eq!(counts.merged, 0, "{t0:?} {t1:?}");
        assert!(after.content_eq(&before));
    }
    let (_, _, counts) = tagged_pair(None, None);
    assert_eq!(counts.merged, 1);
}

fn array_pair(f0: bool, f1: bool) -> (WordIr, WordIr, NumberingCounts) {
    let mut b = B::new();
    let a = b.input("a", 4);
    let c = b.input("b", 4);
    let t = b.input("t", 2);
    let mut ops = Vec::new();
    for flag in [f0, f1] {
        let op =
            b.ir.add_op(
                b.m,
                OpSpec::OnehotMux {
                    sel: t,
                    data: &[a, c],
                },
                None,
                None,
            )
            .unwrap();
        if flag {
            b.ir.set_array_read(op).unwrap();
        }
        ops.push(value(&b.ir, op));
    }
    b.out("x", ops[0]);
    b.out("y", ops[1]);
    let (after, counts) = run(&b.ir);
    (b.ir, after, counts)
}

#[test]
fn two_array_reads_merge_and_the_flag_stays() {
    let (_, after, counts) = array_pair(true, true);
    assert_eq!(counts.merged, 1);
    let ops: Vec<OpId> = after
        .ops_of(after.modules()[0])
        .into_iter()
        .filter(|o| after.op_kind(*o) == OpKind::OnehotMux)
        .collect();
    assert_eq!(ops.len(), 1);
    assert!(after.is_array_read(ops[0]));
}

#[test]
fn an_array_read_and_a_plain_select_do_not_merge() {
    for (f0, f1) in [(true, false), (false, true)] {
        let (before, after, counts) = array_pair(f0, f1);
        assert_eq!(counts.merged, 0);
        assert!(after.content_eq(&before));
    }
    assert_eq!(array_pair(false, false).2.merged, 1);
}

// ---- the whole module --------------------------------------------------------------------------

#[test]
fn a_duplicate_of_a_duplicate_goes_in_one_run_and_the_lowest_op_stays() {
    let mut b = B::new();
    let a = b.input("a", 4);
    let c = b.input("b", 4);
    let p = b.nary(OpKind::And, &[a, c]);
    let q = b.nary(OpKind::And, &[c, a]);
    let np = b.nary(OpKind::Not, &[p]);
    let nq = b.nary(OpKind::Not, &[q]);
    let sp = b.nary(OpKind::Add, &[np, a]);
    let sq = b.nary(OpKind::Add, &[a, nq]);
    b.out("x", sp);
    b.out("y", sq);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.merged, 3);
    let o = outputs(&after);
    assert_eq!(o[0], o[1]);
    assert_eq!(o[0], sp, "the lowest value is the representative");
    exhaustive(&b.ir, &after, &b.inputs);
}

#[test]
fn the_representative_is_the_lowest_even_when_the_walk_reaches_the_other_first() {
    // `q1` is made before `q2` but reads the later `p2`, so the walk numbers `q2` first.
    let mut b = B::new();
    let a = b.input("a", 3);
    let c = b.input("b", 3);
    let q1 = b.nary(OpKind::Not, &[a]);
    let q2 = b.nary(OpKind::Not, &[a]);
    let p1 = b.nary(OpKind::And, &[a, c]);
    let p2 = b.nary(OpKind::And, &[a, c]);
    b.ir.set_arg(b.ir.value_op(q1), 0, p2).unwrap();
    b.ir.set_arg(b.ir.value_op(q2), 0, p1).unwrap();
    let n = number_module(&b.ir, b.m);
    assert_eq!(n.merges, vec![(q2, q1), (p2, p1)]);
    assert_eq!(n.cyclic, 0);
}

#[test]
fn a_value_on_a_word_cycle_and_its_readers_get_no_number() {
    // `w = concat(not(w[0]), i)`: a cycle of words, not of bits. The pass never sees one (the
    // verifier refuses it), but the numbering must not follow it.
    let mut b = B::new();
    let i = b.input("i", 1);
    let z = b.konst(1, 0);
    let w = b.nary(OpKind::Concat, &[z, i]);
    let lo = |b: &mut B| {
        b.op(OpSpec::Extract {
            a: w,
            low: 0,
            width: 1,
        })
    };
    let (l1, l2) = (lo(&mut b), lo(&mut b));
    let n1 = b.nary(OpKind::Not, &[l1]);
    let n2 = b.nary(OpKind::Not, &[l2]);
    b.ir.set_arg(b.ir.value_op(w), 0, n1).unwrap();
    // The reader of a value on the cycle.
    let r1 = b.nary(OpKind::Not, &[n1]);
    let r2 = b.nary(OpKind::Not, &[n2]);
    // A duplicate pair away from the cycle.
    let d1 = b.nary(OpKind::Not, &[i]);
    let d2 = b.nary(OpKind::Not, &[i]);
    for (n, v) in [("r1", r1), ("r2", r2), ("d1", d1), ("d2", d2)] {
        b.out(n, v);
    }
    let n = number_module(&b.ir, b.m);
    assert_eq!(n.merges, vec![(d2, d1)]);
    assert!(n.cyclic >= 5, "{}", n.cyclic);
}

#[test]
fn equal_values_in_two_modules_stay_two() {
    let mut ir = WordIr::new();
    for name in ["m0", "m1"] {
        let m = ir.add_module(name).unwrap();
        let a = ir
            .add_op(
                m,
                OpSpec::Input {
                    name: "a",
                    width: 2,
                },
                None,
                None,
            )
            .unwrap();
        let a = value(&ir, a);
        let n = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Not,
                    args: &[a],
                },
                None,
                None,
            )
            .unwrap();
        let n = value(&ir, n);
        ir.add_op(
            m,
            OpSpec::Output {
                name: "o",
                value: n,
            },
            None,
            None,
        )
        .unwrap();
    }
    let (after, counts) = run(&ir);
    assert_eq!(counts.merged, 0);
    assert!(after.content_eq(&ir));
}

#[test]
fn a_merged_add_that_an_add_reads_is_counted_as_a_cut_tree() {
    let mut b = B::new();
    let a = b.input("a", 4);
    let c = b.input("b", 4);
    let d = b.input("d", 4);
    let s1 = b.nary(OpKind::Add, &[a, c]);
    let s2 = b.nary(OpKind::Add, &[c, a]);
    let t1 = b.nary(OpKind::Add, &[s1, d]);
    let t2 = b.nary(OpKind::Xor, &[s2, d]);
    b.out("x", t1);
    b.out("y", t2);
    let (_, counts) = run(&b.ir);
    // `s2` is read by an xor: its tree is no tree of an add.
    assert_eq!((counts.merged, counts.tree_cuts), (1, 0));
    let mut b = B::new();
    let a = b.input("a", 4);
    let c = b.input("b", 4);
    let d = b.input("d", 4);
    let s1 = b.nary(OpKind::Add, &[a, c]);
    let s2 = b.nary(OpKind::Add, &[c, a]);
    let t1 = b.nary(OpKind::Add, &[s1, d]);
    let t2 = b.nary(OpKind::Add, &[s2, d]);
    b.out("x", t1);
    b.out("y", t2);
    let (_, counts) = run(&b.ir);
    // `s2` and then `t2` merge; `s2` was read by an add.
    assert_eq!((counts.merged, counts.tree_cuts), (2, 1));
}

// ---- the pass, its runner and the thread count -------------------------------------------------

/// Several modules with duplicates of every size, so the plans have different costs.
fn many_modules() -> WordIr {
    let mut ir = WordIr::new();
    for k in 0..12u32 {
        let m = ir.add_module(&format!("m{k}")).unwrap();
        let mut b = B {
            ir,
            m,
            inputs: Vec::new(),
        };
        let a = b.input("a", 6);
        let c = b.input("b", 6);
        let mut acc = a;
        for j in 0..(5 + 40 * k) {
            let x = b.nary(OpKind::Add, &[acc, c]);
            let y = b.nary(OpKind::Add, &[c, acc]);
            acc = b.nary(OpKind::Xor, &[x, y]);
            if j % 3 == 0 {
                acc = b.nary(OpKind::Or, &[acc, a]);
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
    let one = craft_kernel::run_at(1, || run(&ir)).unwrap();
    for threads in [8, 16] {
        let n = craft_kernel::run_at(threads, || run(&ir)).unwrap();
        assert_eq!(n.1, one.1, "{threads} threads");
        assert!(
            craft_word::text::structurally_equal(&n.0, &one.0),
            "{threads} threads"
        );
    }
    assert!(one.1.merged > 0);
}

#[test]
fn the_pass_runs_through_the_runner_and_its_self_check() {
    let ir = many_modules();
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "gvn".into();
    env.seed = 1;
    let mut s = WordSubject {
        ir: ir.clone(),
        regions: regions(),
        onehot_conflicts: 1000,
    };
    let mut pass = Gvn::default();
    run_pass(&mut env, &mut pass, &mut s, &WordRefinement).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(pass.counts.merged > 0);
    let (direct, counts) = run(&ir);
    assert_eq!(pass.counts, counts);
    assert!(craft_word::text::structurally_equal(&s.ir, &direct));
}
