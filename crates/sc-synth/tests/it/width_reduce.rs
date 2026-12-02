//! The narrowing of guarded divisions (the pass `narrow` with the facts off): which divisions it narrows, that the
//! result is the same function as the input on every value (exhaustive with the reference
//! evaluator at 6 bits, a SAT proof of the lowered circuits at 12 bits), and the size.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "tests; c is the bound, o, p, s, x the operands, w the width"
)]

use std::sync::{Arc, OnceLock};

use sc_bit::{BModuleId, BitIr, NodeKind, name_key};
use sc_check::{CheckOpts, OutStatus, check_comb, comb_cut, pair};
use sc_db::{Db, DpRegionTable, LibSet, LoadedLib};
use sc_kernel::Job;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_sat::{BatSolver, Budget};
use sc_synth::lower::check::self_check;
use sc_synth::{DontUse, LowerOpts, Lowered, MatchLib, lower, narrow};
use sc_word::NarrowOpts;
use sc_word::{
    Bits, Evaluator, OpId, OpKind, OpSpec, Pred, ValueId, VerifyOptions, WModuleId, WordIr,
    refines, verify,
};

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

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Nary { kind, args }, None, None)
        .unwrap();
    value(ir, op)
}

fn icmp(ir: &mut WordIr, m: WModuleId, pred: Pred, a: ValueId, b: ValueId) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Icmp { pred, a, b }, None, None)
        .unwrap();
    value(ir, op)
}

fn mux(ir: &mut WordIr, m: WModuleId, sel: ValueId, t: ValueId, f: ValueId) -> ValueId {
    let op = ir.add_op(m, OpSpec::Mux { sel, t, f }, None, None).unwrap();
    value(ir, op)
}

fn konst(ir: &mut WordIr, m: WModuleId, width: u32, v: u64) -> ValueId {
    let bits = Bits::from_u64(width, v).unwrap();
    let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
    value(ir, op)
}

/// How the result of the division is seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    /// `c >= o && ((c - o) % s) == 0`, as the frontend writes it: `and(and(s != 0, c >= o),
    /// eq)`.
    And,
    /// `c >= o ? (c - o) % s : x`: the `1` arm of a multiplexer.
    MuxArm,
    /// `c >= o ? x : (c - o) % s`: the `0` arm, where the guard is false.
    MuxElse,
    /// `((c - o) % s) == 0` with no guard.
    Unguarded,
    /// As `And`, and the division is an output too.
    Shared,
    /// As `And` with the guard `o <= c` written the other way round and a lower bound
    /// `o > 2` beside it.
    Mirrored,
    /// As `And` with only the lower bound `o > 2`, under which `c - o` can wrap.
    LowerOnly,
    /// As `And` with the guard and the difference reading `o` through two `extract` ops of the
    /// same bits, as the frontend writes two reads of one field.
    TwoReads,
    /// As `TwoReads` with the difference reading other bits than the guard.
    OtherBits,
}

const SHAPES: [Shape; 9] = [
    Shape::And,
    Shape::MuxArm,
    Shape::MuxElse,
    Shape::Unguarded,
    Shape::Shared,
    Shape::Mirrored,
    Shape::LowerOnly,
    Shape::TwoReads,
    Shape::OtherBits,
];

fn extract(ir: &mut WordIr, m: WModuleId, a: ValueId, low: u32, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Extract { a, low, width }, None, None)
        .unwrap();
    value(ir, op)
}

/// The module `top` with inputs `p` (`w + 2` bits, `o` is its bits 1 to `w`), `s` and `x`
/// (`w` bits), the division `kind` of `c - o` by `s` seen through `shape`, and the output
/// `y`. Returns the IR, the inputs and the division op.
fn guarded(w: u32, c: u64, kind: OpKind, shape: Shape) -> (WordIr, [ValueId; 3], OpId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let p = input(&mut ir, m, "p", w + 2);
    let o = extract(&mut ir, m, p, 1, w);
    let s = input(&mut ir, m, "s", w);
    let x = input(&mut ir, m, "x", w);
    let k = konst(&mut ir, m, w, c);
    let zero = konst(&mut ir, m, w, 0);
    let g = match shape {
        Shape::Mirrored => {
            let le = icmp(&mut ir, m, Pred::Ule, o, k);
            let two = konst(&mut ir, m, w, 2);
            let gt = icmp(&mut ir, m, Pred::Ugt, o, two);
            nary(&mut ir, m, OpKind::And, &[gt, le])
        }
        Shape::LowerOnly => {
            let two = konst(&mut ir, m, w, 2);
            icmp(&mut ir, m, Pred::Ugt, o, two)
        }
        _ => {
            let nz = icmp(&mut ir, m, Pred::Ne, s, zero);
            let ge = icmp(&mut ir, m, Pred::Uge, k, o);
            nary(&mut ir, m, OpKind::And, &[nz, ge])
        }
    };
    let od = match shape {
        Shape::TwoReads => extract(&mut ir, m, p, 1, w),
        Shape::OtherBits => extract(&mut ir, m, p, 2, w),
        _ => o,
    };
    let d = nary(&mut ir, m, OpKind::Sub, &[k, od]);
    let r = nary(&mut ir, m, kind, &[d, s]);
    let div = ir.value_op(r);
    let y = match shape {
        Shape::MuxArm => mux(&mut ir, m, g, r, x),
        Shape::MuxElse => mux(&mut ir, m, g, x, r),
        _ => {
            let e = icmp(&mut ir, m, Pred::Eq, r, zero);
            if shape == Shape::Unguarded {
                e
            } else {
                nary(&mut ir, m, OpKind::And, &[g, e])
            }
        }
    };
    output(&mut ir, m, "y", y);
    if shape == Shape::Shared {
        output(&mut ir, m, "r", r);
    }
    (ir, [p, s, x], div)
}

/// The divisions narrowed and the dividend bits that became constant 0.
#[derive(Debug, Default, PartialEq, Eq)]
struct NarrowCounts {
    divisions: u32,
    bits: u64,
}

fn narrowed(ir: &WordIr) -> (WordIr, NarrowCounts) {
    let (after, c) = narrow(ir, NarrowOpts::default()).unwrap();
    let counts = NarrowCounts {
        divisions: c.stats.divisions,
        bits: c.stats.dividend_bits,
    };
    let report = verify(&after, &regions(), &VerifyOptions::structural(1000));
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
    (after, counts)
}

/// The dividend of `div` in `ir` as (zero extension source width), if it is
/// `zext(extract(_, 0, k))`, or `Some(0)` for the constant 0.
fn narrow_width(ir: &WordIr, _before: OpId) -> Option<u32> {
    // The pass makes a new division op (the fixtures have one), so it is found by its kind.
    let div = ir
        .ops_of(ir.modules()[0])
        .into_iter()
        .find(|o| {
            matches!(
                ir.op_kind(*o),
                OpKind::DivU | OpKind::ModU | OpKind::DivS | OpKind::ModS
            )
        })
        .unwrap();
    let d = ir.op_args(div)[0];
    let op = ir.value_op(d);
    match ir.op_kind(op) {
        OpKind::Const => (ir.const_bits(op) == Bits::zero(ir.value_width(d))).then_some(0),
        OpKind::Zext => {
            let s = ir.op_args(op)[0];
            let sop = ir.value_op(s);
            (ir.op_kind(sop) == OpKind::Extract && ir.op_attr(sop)[0] == 0)
                .then(|| ir.value_width(s))
        }
        _ => None,
    }
}

// ---- which divisions narrow -------------------------------------------------------------------

#[test]
fn a_guarded_division_gets_the_dividend_width_of_its_guard() {
    for kind in [OpKind::ModU, OpKind::DivU] {
        for (c, k) in [(5u64, 3u32), (255, 8), (256, 9), (1, 1), (0, 0)] {
            for shape in [Shape::And, Shape::MuxArm, Shape::TwoReads] {
                let (ir, _, div) = guarded(32, c, kind, shape);
                let (after, counts) = narrowed(&ir);
                let what = format!("{kind:?} c = {c} {shape:?}");
                assert_eq!(
                    counts,
                    NarrowCounts {
                        divisions: 1,
                        bits: u64::from(32 - k)
                    },
                    "{what}"
                );
                assert_eq!(narrow_width(&after, div), Some(k), "{what}");
                assert_eq!(narrow_width(&ir, div), None, "{what}");
                // Narrowing again changes nothing.
                assert_eq!(narrowed(&after).1, NarrowCounts::default(), "{what}");
            }
        }
    }
    // `o <= c` and `o > 2`: `c - o` is in [0, c - 3].
    let (ir, _, div) = guarded(32, 10, OpKind::ModU, Shape::Mirrored);
    let (after, counts) = narrowed(&ir);
    assert_eq!(counts.divisions, 1);
    assert_eq!(narrow_width(&after, div), Some(3));
}

#[test]
fn a_division_seen_without_its_guard_stays() {
    for kind in [OpKind::ModU, OpKind::DivU, OpKind::ModS, OpKind::DivS] {
        for shape in SHAPES {
            let signed = matches!(kind, OpKind::ModS | OpKind::DivS);
            let (ir, _, div) = guarded(32, 5, kind, shape);
            let (after, counts) = narrowed(&ir);
            let what = format!("{kind:?} {shape:?}");
            let narrows = !signed
                && matches!(
                    shape,
                    Shape::And | Shape::MuxArm | Shape::Mirrored | Shape::TwoReads
                );
            assert_eq!(counts.divisions, u32::from(narrows), "{what}");
            if !narrows {
                assert_eq!(narrow_width(&after, div), None, "{what}");
                assert!(sc_word::text::structurally_equal(&ir, &after), "{what}");
            }
        }
    }
    // A guard of the full width narrows nothing.
    let (ir, _, _) = guarded(32, u64::from(u32::MAX), OpKind::ModU, Shape::And);
    assert_eq!(narrowed(&ir).1, NarrowCounts::default());
}

// ---- exactness --------------------------------------------------------------------------------

/// The values driving the outputs of the one module of `ir`, in op order.
fn outputs(ir: &WordIr) -> Vec<ValueId> {
    let m = ir.modules()[0];
    ir.ops_of(m)
        .into_iter()
        .filter(|op| ir.op_kind(*op) == OpKind::Output)
        .map(|op| ir.op_args(op)[0])
        .collect()
}

/// Every value of `p` (`w + 2` bits) and `s` (`w` bits), with `x` (if any) at `0x2A`: each
/// output of `after` refines the output of `ir`. Returns the number of patterns for which
/// `held(p)` is true.
fn refines_everywhere(
    ir: &WordIr,
    after: &WordIr,
    w: u32,
    inputs: &[ValueId],
    held: impl Fn(u64) -> bool,
    what: &str,
) -> usize {
    let before = Evaluator::new(ir, ir.modules()[0]).unwrap();
    let now = Evaluator::new(after, after.modules()[0]).unwrap();
    let (ob, oa) = (outputs(ir), outputs(after));
    let mut count = 0;
    for pv in 0..1u64 << (w + 2) {
        for sv in 0..1u64 << w {
            let mut free = vec![
                (inputs[0], Bits::from_u64(w + 2, pv).unwrap()),
                (inputs[1], Bits::from_u64(w, sv).unwrap()),
            ];
            if let Some(x) = inputs.get(2) {
                free.push((*x, Bits::from_u64(w, 0x2A).unwrap()));
            }
            let vb = before.eval(&free).unwrap();
            let va = now.eval(&free).unwrap();
            for (b, a) in ob.iter().zip(&oa) {
                let vb = &vb.iter().find(|(v, _)| v == b).unwrap().1;
                let va = &va.iter().find(|(v, _)| v == a).unwrap().1;
                assert!(
                    refines(vb, va),
                    "{what} p = {pv} s = {sv}: {vb:?} against {va:?}"
                );
            }
            count += usize::from(held(pv));
        }
    }
    count
}

/// [`refines_everywhere`] for [`guarded`] at 6 bits.
fn exhaustive(c: u64, kind: OpKind, shape: Shape) -> usize {
    let w = 6;
    let (ir, inputs, _) = guarded(w, c, kind, shape);
    let (after, _) = narrowed(&ir);
    let what = format!("{kind:?} c = {c} {shape:?}");
    refines_everywhere(&ir, &after, w, &inputs, |pv| ((pv >> 1) & 0x3F) <= c, &what)
}

#[test]
fn narrowing_is_exact_on_every_value() {
    for kind in [OpKind::ModU, OpKind::DivU] {
        for c in [0u64, 1, 5, 31, 32] {
            for shape in SHAPES {
                let held = exhaustive(c, kind, shape);
                assert_eq!(held, (c as usize + 1) * 4 * 64);
            }
        }
    }
}

/// Four divisions under one `and` in one module: bounds 0, 5 and 20 on `o`, and one on a
/// value whose top bit is a don't-care, beside a conjunct that compares a don't-care.
#[test]
fn several_divisions_and_dont_care_bits_narrow_exactly() {
    let w = 6;
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let p = input(&mut ir, m, "p", w + 2);
    let s = input(&mut ir, m, "s", w);
    let o = extract(&mut ir, m, p, 1, w);
    let dc = ir
        .add_op(m, OpSpec::Undef { width: 1 }, None, None)
        .unwrap();
    let dc = value(&ir, dc);
    let low = extract(&mut ir, m, p, 0, w - 1);
    let half = nary(&mut ir, m, OpKind::Concat, &[dc, low]);
    let zero = konst(&mut ir, m, w, 0);
    let mut conds = Vec::new();
    let mut eqs = Vec::new();
    for (x, c) in [(o, 0u64), (o, 5), (o, 20), (half, 9)] {
        let k = konst(&mut ir, m, w, c);
        conds.push(icmp(&mut ir, m, Pred::Uge, k, x));
        let d = nary(&mut ir, m, OpKind::Sub, &[k, x]);
        let r = nary(&mut ir, m, OpKind::ModU, &[d, s]);
        eqs.push(icmp(&mut ir, m, Pred::Eq, r, zero));
    }
    let bit0 = konst(&mut ir, m, 1, 0);
    conds.push(icmp(&mut ir, m, Pred::Eq, dc, bit0));
    let g = nary(&mut ir, m, OpKind::And, &conds);
    let mut all = vec![g];
    all.extend(eqs);
    let y = nary(&mut ir, m, OpKind::And, &all);
    output(&mut ir, m, "y", y);
    let (after, counts) = narrowed(&ir);
    assert_eq!(
        counts,
        NarrowCounts {
            divisions: 4,
            bits: 6 + 3 + 1 + 2
        }
    );
    refines_everywhere(&ir, &after, w, &[p, s], |_| true, "four divisions");
}

// ---- the lowered circuits ---------------------------------------------------------------------

fn top(bit: &BitIr) -> BModuleId {
    bit.modules()
        .into_iter()
        .find(|m| bit.module_name(*m) == "top")
        .unwrap()
}

fn lowered(ir: &WordIr) -> Lowered {
    let l = lower(ir, sky130(), match_lib(), &LowerOpts::default()).unwrap();
    let found = self_check(ir, &l, 8, 7).unwrap();
    assert!(found.is_empty(), "{found:#?}");
    l
}

fn gates(bit: &BitIr) -> usize {
    let m = top(bit);
    bit.nodes_of(m)
        .into_iter()
        .filter(|n| matches!(bit.node_kind(*n), NodeKind::And | NodeKind::Xor))
        .count()
}

#[test]
fn the_narrow_circuit_is_proved_equal_and_smaller() {
    let w = 12;
    for kind in [OpKind::ModU, OpKind::DivU] {
        let (ir, _, _) = guarded(w, 100, kind, Shape::And);
        let (after, counts) = narrowed(&ir);
        assert_eq!(counts.divisions, 1);
        let (lb, la) = (lowered(&ir), lowered(&after));
        let (mb, ma) = (top(&lb.bit), top(&la.bit));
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
        assert_eq!(report.outputs.len(), 1, "{kind:?}");
        for (point, status) in &report.outputs {
            assert_eq!(status, &OutStatus::Equal, "{kind:?} {point:?}");
        }
        // A 7-bit array in place of a 12-bit one.
        let (gb, ga) = (gates(&lb.bit), gates(&la.bit));
        assert!(2 * ga < gb, "{kind:?}: {ga} gates after, {gb} before");
    }
}
