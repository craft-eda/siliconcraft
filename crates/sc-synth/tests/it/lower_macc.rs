//! Why this file is Rust: the lowering of `macc` against the tree of `mul` and `add` ops that
//! today's path lowers, by gate count, region records and SAT, at widths a Bit IR text case
//! cannot sweep (the text hosts no arithmetic regions).
//!
//! A `macc` is one counter tree and one final adder, built by the builder of the addend trees,
//! so for every term kind its lowering must equal the lowering of the equivalent tree of ops:
//! the same gate count, the same regions and records, and (by SAT) the same function. The
//! function of each is also held to the Word evaluator by the self-check of the lowering.
//! For every shape of this file, widths 1 to 4 run the Word evaluator on the `macc` form and on
//! the tree form at every input value and require equal outputs; widths 1, 2, 3, 4, 8 and 16 lower
//! both forms and prove them equal by SAT (the two lowerings share their partial products, so the
//! proof is a structural match, and a product is as wide as the sum). The faults of the lowering
//! are each shown to change the function by the same SAT check, apart from the node numbers.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, c, d are operands, w a width"
)]

use sc_bit::name_key;
use sc_check::{CheckOpts, OutStatus, check_comb, comb_cut, pair};
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget};
use sc_synth::lower::casts::CastFault;
use sc_synth::lower::check::self_check;
use sc_synth::{LowerOpts, Lowered, lower};
use sc_word::{Bits, Evaluator, Ext, MaccTerm, OpKind, OpSpec, Val, ValueId, WordIr, refines};

use crate::common::fixture::{libs, match_lib};
use crate::common::word_oracle::B;

/// A term: sign, factors, extension, shift.
fn term(sub: bool, a: ValueId, b: Option<ValueId>, ext: Ext, shift: u32) -> MaccTerm {
    MaccTerm {
        sub,
        a,
        b,
        ext,
        shift,
    }
}

/// The constant `v` at width `w`, truncated.
fn kc(b: &mut B, w: u32, v: u64) -> ValueId {
    b.k(w, v & ((1u64 << w) - 1))
}

fn macc(b: &mut B, w: u32, terms: &[MaccTerm]) -> ValueId {
    b.op(OpSpec::Macc { terms, width: w })
}

/// The same sum as a tree of ops, the shape that `csa_merge` makes a `macc` of.
type Shape = fn(&mut B, u32, bool) -> ValueId;

/// `a + b + c`.
fn plain_sum(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let (x, y, z) = (b.input("a", w), b.input("b", w), b.input("c", w));
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, x, None, Ext::None, 0),
                term(false, y, None, Ext::None, 0),
                term(false, z, None, Ext::None, 0),
            ],
        );
    }
    b.nary(OpKind::Add, &[x, y, z])
}

/// `a * b + c`.
fn product_plus_addend(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let (x, y, z) = (b.input("a", w), b.input("b", w), b.input("c", w));
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, x, Some(y), Ext::None, 0),
                term(false, z, None, Ext::None, 0),
            ],
        );
    }
    let p = b.nary(OpKind::Mul, &[x, y]);
    b.nary(OpKind::Add, &[p, z])
}

/// The width of a narrow factor and its extension: a factor of the width of the sum has none.
fn narrow(w: u32) -> (u32, Ext) {
    if w >= 2 {
        (w.div_ceil(2), Ext::Sext)
    } else {
        (w, Ext::None)
    }
}

/// `sext(a) * sext(b) + c`, the factors narrower than the sum.
fn signed_product(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let (n, e) = narrow(w);
    let (x, y, z) = (b.input("a", n), b.input("b", n), b.input("c", w));
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, x, Some(y), e, 0),
                term(false, z, None, Ext::None, 0),
            ],
        );
    }
    let (ex, ey) = if e == Ext::None {
        (x, y)
    } else {
        (b.ext(OpKind::Sext, x, w), b.ext(OpKind::Sext, y, w))
    };
    let p = b.nary(OpKind::Mul, &[ex, ey]);
    b.nary(OpKind::Add, &[p, z])
}

/// `a - b - c`.
fn subtracted(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let (x, y, z) = (b.input("a", w), b.input("b", w), b.input("c", w));
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, x, None, Ext::None, 0),
                term(true, y, None, Ext::None, 0),
                term(true, z, None, Ext::None, 0),
            ],
        );
    }
    let t = b.nary(OpKind::Sub, &[x, y]);
    b.nary(OpKind::Sub, &[t, z])
}

/// A constant op shifted left by `k`, as the frontend writes `x << k`.
fn shl(b: &mut B, x: ValueId, w: u32, k: u32) -> ValueId {
    if k == 0 {
        return x;
    }
    let amount = kc(b, w, u64::from(k));
    b.nary(OpKind::Shl, &[x, amount])
}

/// `(a << 1) + (zext(b) << 1) - (c << 1)`, shifts as far as the width allows.
fn shifted(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let k = u32::from(w >= 2);
    let (n, e) = if w >= 2 {
        (w - 1, Ext::Zext)
    } else {
        (w, Ext::None)
    };
    let (x, y, z) = (b.input("a", w), b.input("b", n), b.input("c", w));
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, x, None, Ext::None, k),
                term(false, y, None, e, k),
                term(true, z, None, Ext::None, k),
            ],
        );
    }
    let ey = if e == Ext::None {
        y
    } else {
        b.ext(OpKind::Zext, y, w)
    };
    let (sx, sy, sz) = (shl(b, x, w, k), shl(b, ey, w, k), shl(b, z, w, k));
    let t = b.nary(OpKind::Add, &[sx, sy]);
    b.nary(OpKind::Sub, &[t, sz])
}

/// `a + b - 5`, a constant term.
fn constant_term(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let (x, y) = (b.input("a", w), b.input("b", w));
    let c = kc(b, w, 5);
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, x, None, Ext::None, 0),
                term(false, y, None, Ext::None, 0),
                term(true, c, None, Ext::None, 0),
            ],
        );
    }
    let t = b.nary(OpKind::Add, &[x, y]);
    b.nary(OpKind::Sub, &[t, c])
}

/// `a * 7 + b`, a product by a constant (canonical signed digits).
fn product_by_a_constant(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let (x, y) = (b.input("a", w), b.input("b", w));
    let c = kc(b, w, 7);
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, x, Some(c), Ext::None, 0),
                term(false, y, None, Ext::None, 0),
            ],
        );
    }
    let p = b.nary(OpKind::Mul, &[x, c]);
    b.nary(OpKind::Add, &[p, y])
}

/// `sext(a) * sext(b) - (c << 1) + d zext + 3`.
fn mixed(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let (n, e) = narrow(w);
    let k = u32::from(w >= 2);
    let (x, y, z) = (b.input("a", n), b.input("b", n), b.input("c", w));
    let d = b.input("d", n);
    let c = kc(b, w, 3);
    let ze = if n < w { Ext::Zext } else { Ext::None };
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, x, Some(y), e, 0),
                term(true, z, None, Ext::None, k),
                term(false, d, None, ze, 0),
                term(false, c, None, Ext::None, 0),
            ],
        );
    }
    let (ex, ey) = if e == Ext::None {
        (x, y)
    } else {
        (b.ext(OpKind::Sext, x, w), b.ext(OpKind::Sext, y, w))
    };
    let p = b.nary(OpKind::Mul, &[ex, ey]);
    let sz = shl(b, z, w, k);
    let ed = if ze == Ext::None {
        d
    } else {
        b.ext(OpKind::Zext, d, w)
    };
    let t = b.nary(OpKind::Sub, &[p, sz]);
    b.nary(OpKind::Add, &[t, ed, c])
}

/// `zext(a) * zext(b) + c`, the factors narrower than the sum.
fn zext_product(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let n = if w >= 2 { w.div_ceil(2) } else { w };
    let e = if n < w { Ext::Zext } else { Ext::None };
    let (x, y, z) = (b.input("a", n), b.input("b", n), b.input("c", w));
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, x, Some(y), e, 0),
                term(false, z, None, Ext::None, 0),
            ],
        );
    }
    let (ex, ey) = if e == Ext::None {
        (x, y)
    } else {
        (b.ext(OpKind::Zext, x, w), b.ext(OpKind::Zext, y, w))
    };
    let p = b.nary(OpKind::Mul, &[ex, ey]);
    b.nary(OpKind::Add, &[p, z])
}

/// `c - sext(a) * sext(b)`.
fn subtracted_signed_product(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let (n, e) = narrow(w);
    let (z, x, y) = (b.input("c", w), b.input("a", n), b.input("b", n));
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, z, None, Ext::None, 0),
                term(true, x, Some(y), e, 0),
            ],
        );
    }
    let (ex, ey) = if e == Ext::None {
        (x, y)
    } else {
        (b.ext(OpKind::Sext, x, w), b.ext(OpKind::Sext, y, w))
    };
    let p = b.nary(OpKind::Mul, &[ex, ey]);
    b.nary(OpKind::Sub, &[z, p])
}

/// `(a * b) << k + c`, a shifted product.
fn shifted_product(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let k = u32::from(w >= 2);
    let (x, y, z) = (b.input("a", w), b.input("b", w), b.input("c", w));
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, x, Some(y), Ext::None, k),
                term(false, z, None, Ext::None, 0),
            ],
        );
    }
    let p = b.nary(OpKind::Mul, &[x, y]);
    let sp = shl(b, p, w, k);
    b.nary(OpKind::Add, &[sp, z])
}

/// `sext(a) * b + c` where `b` has the width of the sum: one narrow and one full-width factor.
fn narrow_times_full(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let (n, e) = narrow(w);
    let (x, y, z) = (b.input("a", n), b.input("b", w), b.input("c", w));
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, x, Some(y), e, 0),
                term(false, z, None, Ext::None, 0),
            ],
        );
    }
    let ex = if e == Ext::None {
        x
    } else {
        b.ext(OpKind::Sext, x, w)
    };
    let p = b.nary(OpKind::Mul, &[ex, y]);
    b.nary(OpKind::Add, &[p, z])
}

/// `5 * a + b`, the constant is the first factor (the swap of the constant product).
fn constant_first_factor(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let (x, y) = (b.input("a", w), b.input("b", w));
    let c = kc(b, w, 5);
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, c, Some(x), Ext::None, 0),
                term(false, y, None, Ext::None, 0),
            ],
        );
    }
    let p = b.nary(OpKind::Mul, &[c, x]);
    b.nary(OpKind::Add, &[p, y])
}

/// `sext(1) * sext(a) + b`, a constant factor narrower than the sum, with a sign extension.
fn narrow_constant_sext(b: &mut B, w: u32, want_macc: bool) -> ValueId {
    let (n, e) = narrow(w);
    let (x, y) = (b.input("a", n), b.input("b", w));
    let c = kc(b, n, 1);
    if want_macc {
        return macc(
            b,
            w,
            &[
                term(false, c, Some(x), e, 0),
                term(false, y, None, Ext::None, 0),
            ],
        );
    }
    // A product reads a constant factor from its `const` op, so the sign extension of the
    // constant is the constant `canonicalize` makes of it: all ones at one bit, else 1.
    let (ec, ex) = if e == Ext::None {
        (c, x)
    } else {
        let ones = if n == 1 { u64::MAX >> (64 - w) } else { 1 };
        (kc(b, w, ones), b.ext(OpKind::Sext, x, w))
    };
    let p = b.nary(OpKind::Mul, &[ec, ex]);
    b.nary(OpKind::Add, &[p, y])
}

const SHAPES: [(&str, Shape); 14] = [
    ("plain sum of three", plain_sum),
    ("product plus addend", product_plus_addend),
    ("signed product", signed_product),
    ("subtracted terms", subtracted),
    ("shifted terms", shifted),
    ("constant term", constant_term),
    ("product by a constant", product_by_a_constant),
    ("mixed terms", mixed),
    ("zero extended product", zext_product),
    ("subtracted signed product", subtracted_signed_product),
    ("shifted product", shifted_product),
    ("narrow times full-width factor", narrow_times_full),
    ("constant as first factor", constant_first_factor),
    ("narrow constant factor with sext", narrow_constant_sext),
];

/// A module, its inputs with their widths and its output.
type Built = (WordIr, Vec<(ValueId, u32)>, ValueId);

/// The module of `shape` at width `w` with the `macc` form (`which` 0) or the tree form (1).
fn build(shape: Shape, w: u32, which: usize) -> Built {
    let mut b = B::new();
    let y = shape(&mut b, w, which == 0);
    b.out("y", y);
    // The inputs are the values made by the `input` ops, in order.
    let ins: Vec<(ValueId, u32)> =
        b.ir.ops_of(b.m)
            .into_iter()
            .filter(|op| b.ir.op_kind(*op) == OpKind::Input)
            .map(|op| {
                let v = ValueId::new(b.ir.op_results(op).start);
                (v, b.ir.value_width(v))
            })
            .collect();
    (b.ir, ins, y)
}

/// Both forms of a shape, each in a module of its own, so that the ops of one form are not
/// lowered with the other.
fn forms(shape: Shape, w: u32) -> [Built; 2] {
    [build(shape, w, 0), build(shape, w, 1)]
}

fn lowered(ir: &WordIr, marks: bool) -> Lowered {
    let opts = LowerOpts {
        arith_regions: marks.then_some(1),
        ..LowerOpts::default()
    };
    let l = lower(ir, libs(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
    let found = self_check(ir, &l, 8, 7).unwrap();
    assert!(found.is_empty(), "{found:#?}");
    l
}

/// The Word evaluator on both forms at every input value: the outputs are equal.
fn exhaustive(shape: Shape, w: u32) {
    let [(ia, ina, ya), (ib, inb, yb)] = forms(shape, w);
    let (ea, eb) = (
        Evaluator::new(&ia, ia.modules()[0]).unwrap(),
        Evaluator::new(&ib, ib.modules()[0]).unwrap(),
    );
    let bits: u32 = ina.iter().map(|(_, n)| *n).sum();
    assert!(bits <= 16, "{bits} input bits");
    for p in 0..1u64 << bits {
        let mut at = 0;
        let mut free_a = Vec::new();
        let mut free_b = Vec::new();
        for (k, (v, n)) in ina.iter().enumerate() {
            let x = Bits::from_u64(*n, (p >> at) & ((1u64 << n) - 1)).unwrap();
            at += n;
            free_a.push((*v, x.clone()));
            free_b.push((inb[k].0, x));
        }
        let get =
            |r: Vec<(ValueId, Val)>, y: ValueId| r.into_iter().find(|(v, _)| *v == y).unwrap().1;
        let (x, y) = (
            get(ea.eval(&free_a).unwrap(), ya),
            get(eb.eval(&free_b).unwrap(), yb),
        );
        assert!(
            refines(&x, &y) && refines(&y, &x),
            "pattern {p}: {x:?} {y:?}"
        );
    }
}

/// The result of the SAT comparison of two lowerings, one status per output.
fn compare(a: &Lowered, b: &Lowered) -> Vec<OutStatus> {
    let (ma, mb) = (a.bit.modules()[0], b.bit.modules()[0]);
    let pairs = pair(
        &comb_cut(&a.bit, ma),
        &comb_cut(&b.bit, mb),
        &name_key(&a.bit, ma),
        &name_key(&b.bit, mb),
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
        (&a.bit, ma),
        (&b.bit, mb),
        &pairs,
        &opts,
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    assert_ne!(report.outputs.len(), 0, "no output was compared");
    report.outputs.into_iter().map(|(_, s)| s).collect()
}

/// The two lowerings proved equal output by output.
fn proved_equal(a: &Lowered, b: &Lowered) {
    for (k, status) in compare(a, b).iter().enumerate() {
        assert_eq!(status, &OutStatus::Equal, "output {k}");
    }
}

fn nodes(l: &Lowered) -> usize {
    l.bit.nodes_of(l.bit.modules()[0]).len()
}

/// Each shape of this file, `macc` form against tree form: at widths 1 to 4 the evaluator on both
/// forms at every input value; at widths 1, 2, 3, 4, 8 and 16 the two lowerings with equal gate
/// count, regions and records, and equal by SAT.
#[test]
fn a_macc_lowers_as_the_tree_of_ops_it_stands_for() {
    for (name, shape) in SHAPES {
        for w in 1..=4 {
            exhaustive(shape, w);
        }
        for w in [1u32, 2, 3, 4, 8, 16] {
            let [(ia, ..), (ib, ..)] = forms(shape, w);
            let ib = sc_synth::csa_merge(&ib, &sc_synth::CsaCfg::default())
                .unwrap()
                .0;
            let (a, b) = (lowered(&ia, true), lowered(&ib, true));
            assert_eq!(nodes(&a), nodes(&b), "{name} at {w}: gates");
            assert_eq!(
                format!("{:?}", a.regions),
                format!("{:?}", b.regions),
                "{name} at {w}: regions"
            );
            assert_eq!(
                format!("{:?}", a.region_addends),
                format!("{:?}", b.region_addends),
                "{name} at {w}: records"
            );
            proved_equal(&a, &b);
            // The marks change no gate of the macc.
            assert_eq!(nodes(&a), nodes(&lowered(&ia, false)), "{name} at {w}");
        }
    }
}

/// The `Sum` region of a `macc` holds the record of its addends, one for each term, the final
/// adder is an `Add` region inside it, and the roles name the operand bits.
#[test]
fn a_macc_is_a_sum_region_with_one_addend_for_each_term() {
    let w = 8;
    let (ir, ins, _) = build(mixed, w, 0);
    let l = lowered(&ir, true);
    let sums: Vec<usize> = (0..l.regions.len())
        .filter(|&k| l.regions[k].1.kind == sc_db::ArithKind::Sum)
        .collect();
    let adds: Vec<usize> = (0..l.regions.len())
        .filter(|&k| l.regions[k].1.kind == sc_db::ArithKind::Add)
        .collect();
    assert_eq!((sums.len(), adds.len()), (1, 1), "{:?}", l.regions);
    let s = sums[0];
    let rec = &l.region_addends[s];
    assert_eq!(rec.len(), 4);
    assert!(rec[0].product && rec[0].signed_a && rec[0].signed_b && !rec[0].neg);
    assert_eq!((rec[0].width_a, rec[0].width_b), (4, 4));
    assert!(!rec[1].product && rec[1].neg && rec[1].shift == 1);
    assert!(!rec[2].product && rec[2].ext == sc_db::Ext::Zero && rec[2].width_a == 4);
    assert!(!rec[3].product && !rec[3].neg);
    assert_eq!(l.region_addends[adds[0]].len(), 0);
    assert_eq!(
        l.regions[adds[0]]
            .1
            .parent
            .map(sc_core::id::DpRegionId::raw),
        Some(1 + s as u32)
    );
    let roles = l.bit.arith_ports(
        l.bit.modules()[0],
        sc_core::id::DpRegionId::new(1 + s as u32),
    );
    let find = |r: sc_db::Role| roles.iter().find(|x| x.0 == r).map(|x| x.1);
    let bits = |v: ValueId| l.map.get(v).unwrap().to_vec();
    assert_eq!(find(sc_db::Role::FuseA(0, 0)), Some(bits(ins[0].0)[0]));
    assert_eq!(find(sc_db::Role::FuseB(0, 0)), Some(bits(ins[1].0)[0]));
    assert_eq!(find(sc_db::Role::FuseA(1, 0)), Some(bits(ins[2].0)[0]));
    assert_eq!(find(sc_db::Role::FuseA(2, 0)), Some(bits(ins[3].0)[0]));
}

/// The lowering of `shape` at `w` with the fault `fault` set (no self-check, which the fault
/// fails by design).
fn faulted(shape: Shape, w: u32, fault: CastFault) -> Lowered {
    let (ir, ..) = build(shape, w, 0);
    let opts = LowerOpts {
        cast_fault: fault,
        ..LowerOpts::default()
    };
    lower(&ir, libs(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"))
}

/// Each fault of the lowering of `macc` changes the function, whatever the numbering of the
/// nodes: the faulted lowering against the lowering without it, by SAT, on a shape that has the
/// rule the fault breaks. The pass cases see a fault by their pinned node numbers as well.
#[test]
fn each_fault_of_the_macc_lowering_changes_the_function() {
    let w = 4;
    let faults: [(&str, Shape, CastFault); 6] = [
        ("sign dropped", subtracted, CastFault::MaccSignDropped),
        (
            "sign bit weight dropped",
            signed_product,
            CastFault::MaccBaughWooleySignPositive,
        ),
        ("borrow not made", subtracted, CastFault::MaccSubPowNoop),
        ("shift ignored", shifted, CastFault::MaccShiftIgnored),
        (
            "constant dropped",
            constant_term,
            CastFault::MaccConstantDropped,
        ),
        (
            "signed digit flipped",
            product_by_a_constant,
            CastFault::MaccCsdSignFlipped,
        ),
    ];
    for (name, shape, fault) in faults {
        let good = faulted(shape, w, CastFault::None);
        let bad = faulted(shape, w, fault);
        let differs = compare(&good, &bad)
            .iter()
            .any(|s| matches!(s, OutStatus::Differs(_)));
        assert!(
            differs,
            "{name}: the faulted lowering has the same function"
        );
    }
}

/// `csa_merge` of the ops form of each shape is a function-preserving rewrite: at widths 1 to 4
/// the evaluator on the ops form and on its merge at every input value (the inputs keep their
/// IDs), and at widths 8 and 16 on 3000 random patterns (the chained and the tree form are a hard miter).
#[test]
fn csa_merge_of_the_ops_form_keeps_the_function() {
    for (name, shape) in SHAPES {
        for w in [1u32, 2, 3, 4, 8, 16] {
            let (ib, ins, y) = build(shape, w, 1);
            let merged = sc_synth::csa_merge(&ib, &sc_synth::CsaCfg::default())
                .unwrap()
                .0;
            {
                let (ea, eb) = (
                    Evaluator::new(&ib, ib.modules()[0]).unwrap(),
                    Evaluator::new(&merged, merged.modules()[0]).unwrap(),
                );
                let bits: u32 = ins.iter().map(|(_, n)| *n).sum();
                let (count, mut seed) = if w <= 4 {
                    (1u64 << bits, 0)
                } else {
                    (3000, 0x9e37_79b9_7f4a_7c15u64)
                };
                for q in 0..count {
                    let mut free = Vec::new();
                    let mut at = 0;
                    for (v, n) in &ins {
                        let x = if w <= 4 {
                            (q >> at) & ((1u64 << n) - 1)
                        } else {
                            seed ^= seed << 13;
                            seed ^= seed >> 7;
                            seed ^= seed << 17;
                            seed & ((1u64 << n) - 1)
                        };
                        at += n;
                        free.push((*v, Bits::from_u64(*n, x).unwrap()));
                    }
                    let p = q;
                    let get =
                        |r: Vec<(ValueId, Val)>| r.into_iter().find(|(v, _)| *v == y).unwrap().1;
                    let (a, b) = (get(ea.eval(&free).unwrap()), get(eb.eval(&free).unwrap()));
                    assert!(
                        refines(&a, &b) && refines(&b, &a),
                        "{name} at {w}, pattern {p}: {a:?} {b:?}"
                    );
                }
            }
        }
    }
}
