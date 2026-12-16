//! Tests of the hints of the check (`check_comb_hinted`): a hint is asked first, merged only
//! when it is proved, and a wrong hint never makes an output `Equal`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x, y name the circuits"
)]

use std::sync::Arc;

use sc_bit::{BModuleId, BitIr, Lit};
use sc_check::local::table_equal;
use sc_check::{
    CheckOpts, CheckReport, Encoder, Hint, HintCounts, LocalIndex, OutStatus, Pairs, Patterns,
    check_comb, check_comb_hinted, comb_cut, id_key, pair, simulate,
};
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget};

fn or(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit) -> Lit {
    ir.and(m, a.not(), b.not(), None).unwrap().not()
}

/// A ripple adder of `n` bits and its literals: the sums and the carries into bits 1 to `n`.
/// `cells` builds it as a netlist reads back: XOR nodes and the carry as the OR of three
/// ANDs. Otherwise the XOR is three ANDs and the carry is `a b + c (a ^ b)`.
struct Adder {
    ir: BitIr,
    m: BModuleId,
    sums: Vec<Lit>,
    carries: Vec<Lit>,
}

fn s_last(sums: &[Lit]) -> Lit {
    *sums.last().expect("a sum")
}

fn adder(n: u32, cells: bool) -> Adder {
    let mut ir = BitIr::new();
    let m = ir.add_module("add");
    let a: Vec<Lit> = (0..n).map(|i| ir.add_input(m, "a", i).unwrap()).collect();
    let b: Vec<Lit> = (0..n).map(|i| ir.add_input(m, "b", i).unwrap()).collect();
    let mut c = ir.add_input(m, "ci", 0).unwrap();
    let (mut sums, mut carries) = (Vec::new(), Vec::new());
    for (i, (&x, &y)) in (0..).zip(a.iter().zip(&b)) {
        if cells {
            let p = ir.xor(m, x, y, None).unwrap();
            let s = ir.xor(m, p, c, None).unwrap();
            let xy = ir.and(m, x, y, None).unwrap();
            let xc = ir.and(m, x, c, None).unwrap();
            let yc = ir.and(m, y, c, None).unwrap();
            let t = or(&mut ir, m, xy, xc);
            c = or(&mut ir, m, t, yc);
            sums.push(s);
        } else {
            let l = ir.and(m, x, y.not(), None).unwrap();
            let r = ir.and(m, x.not(), y, None).unwrap();
            let p = or(&mut ir, m, l, r);
            let l = ir.and(m, p, c.not(), None).unwrap();
            let r = ir.and(m, p.not(), c, None).unwrap();
            let s = or(&mut ir, m, l, r);
            let g = ir.and(m, x, y, None).unwrap();
            let pc = ir.and(m, p, c, None).unwrap();
            c = or(&mut ir, m, g, pc);
            sums.push(s);
        }
        carries.push(c);
        ir.add_output(m, "s", i, s_last(&sums)).unwrap();
    }
    ir.add_output(m, "co", 0, c).unwrap();
    Adder {
        ir,
        m,
        sums,
        carries,
    }
}

/// `y` is the AND of the 16 inputs `x`, `z` the same with `x[15]` complemented: both are 0 on
/// nearly every random pattern, so simulation does not tell them apart. With `swap` the
/// outputs `y` and `z` are exchanged.
fn wide(swap: bool) -> (BitIr, BModuleId, Lit, Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("wide");
    let x: Vec<Lit> = (0..16).map(|i| ir.add_input(m, "x", i).unwrap()).collect();
    let mut y = x[0];
    for &l in &x[1..15] {
        y = ir.and(m, y, l, None).unwrap();
    }
    let z = ir.and(m, y, x[15].not(), None).unwrap();
    let y = ir.and(m, y, x[15], None).unwrap();
    let (y, z) = if swap { (z, y) } else { (y, z) };
    ir.add_output(m, "y", 0, y).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    (ir, m, y, z)
}

fn opts(conflicts: u64) -> CheckOpts {
    CheckOpts {
        sim_words: 1,
        budget: Budget::conflicts(conflicts),
        escalation: 0,
        members: 1,
        local: false,
        seed: 3,
    }
}

fn paired(a: (&BitIr, BModuleId), b: (&BitIr, BModuleId)) -> Pairs {
    pair(
        &comb_cut(a.0, a.1),
        &comb_cut(b.0, b.1),
        &id_key(a.0),
        &id_key(b.0),
    )
    .unwrap()
}

fn hinted(
    a: (&BitIr, BModuleId),
    b: (&BitIr, BModuleId),
    o: &CheckOpts,
    hints: &[Hint],
) -> CheckReport {
    check_comb_hinted(
        a,
        b,
        &paired(a, b),
        (o, hints),
        &mut BatSolver::new(),
        &Job::default(),
    )
    .unwrap()
}

fn undecided(r: &CheckReport) -> usize {
    r.outputs
        .iter()
        .filter(|o| o.1 == OutStatus::Undecided)
        .count()
}

#[test]
fn hints_decide_what_the_budget_leaves_open() {
    let a = adder(8, false);
    let b = adder(8, true);
    let (sa, sb) = ((&a.ir, a.m), (&b.ir, b.m));
    let o = opts(0);
    // No conflict is allowed: without hints the sweep cannot prove the carries.
    let plain = check_comb(
        sa,
        sb,
        &paired(sa, sb),
        &o,
        &mut BatSolver::new(),
        &Job::default(),
    )
    .unwrap();
    assert!(undecided(&plain) > 0, "{plain:?}");
    // No hints is the plain check.
    assert_eq!(hinted(sa, sb, &o, &[]), plain);
    // Each sum and carry of the netlist form against its literal in the subject form: every
    // query closes on the merged points of the bit before, so a truth table proves it.
    let hints: Vec<Hint> = a
        .sums
        .iter()
        .zip(&b.sums)
        .chain(a.carries.iter().zip(&b.carries))
        .map(|(&a, &b)| Hint { a, b })
        .collect();
    let r = hinted(sa, sb, &o, &hints);
    assert!(r.all_equal(), "{r:?}");
    // A complemented pair is the same hint.
    let flipped: Vec<Hint> = hints
        .iter()
        .map(|h| Hint {
            a: h.a.not(),
            b: h.b.not(),
        })
        .collect();
    assert!(hinted(sa, sb, &o, &flipped).all_equal());
}

#[test]
fn the_gates_inside_a_proved_cell_are_not_swept() {
    // The netlist form of the adder: a sum is two XORs and a carry the OR of three ANDs, and
    // every sum and carry is hinted. The hints are asked first and each is proved by its
    // truth table over the cell inputs; the gates inside the cells then lie on no path to an
    // output that avoids a merged gate, so they are not asked and not merged. The merges are
    // the hints alone, with the reduction and local matching on.
    let a = adder(8, false);
    let b = adder(8, true);
    let (sa, sb) = ((&a.ir, a.m), (&b.ir, b.m));
    let hints: Vec<Hint> = a
        .sums
        .iter()
        .zip(&b.sums)
        .chain(a.carries.iter().zip(&b.carries))
        .map(|(&a, &b)| Hint { a, b })
        .collect();
    let o = CheckOpts {
        local: true,
        members: sc_check::MEMBER_TRIES,
        ..opts(0)
    };
    let r = hinted(sa, sb, &o, &hints);
    assert!(r.all_equal(), "{r:?}");
    assert_eq!(r.merged, 16, "{r:?}");
    // Every hint is proved by its truth table, none needs the solver.
    assert_eq!(
        r.hints,
        HintCounts {
            given: 16,
            proved_table: 16,
            ..HintCounts::default()
        },
        "{r:?}"
    );
    // Without hints the sweep merges the gates inside the cells too.
    let plain = hinted(
        sa,
        sb,
        &CheckOpts {
            budget: Budget::conflicts(100_000),
            ..o
        },
        &[],
    );
    assert!(plain.all_equal(), "{plain:?}");
    assert!(plain.merged > 16, "{plain:?}");
}

#[test]
fn a_wrong_hint_is_refuted_and_never_merged() {
    // The same circuit on both sides; the hints pair `y` with `z` and `z` with `y`.
    // Simulation does not tell them apart and their cones have 16 points, so the solver is
    // asked and refutes them. Merged on the hint alone, `y` would be compared with `z` and
    // the check would fail.
    let (ira, ma, ya, za) = wide(false);
    let (irb, mb, yb, zb) = wide(false);
    let hints = [Hint { a: za, b: yb }, Hint { a: ya, b: zb }];
    let pats = sc_check::patterns(opts(0).seed, 16, 1);
    let cut = comb_cut(&ira, ma);
    let v = simulate(&ira, ma, &cut, &pats).unwrap();
    assert_eq!(
        v.node(ya.node()),
        v.node(za.node()),
        "simulation tells y from z"
    );
    let r = hinted((&ira, ma), (&irb, mb), &opts(100_000), &hints);
    assert!(r.all_equal(), "{r:?}");
    // The right hints decide the same.
    let right = [Hint { a: ya, b: yb }, Hint { a: za, b: zb }];
    assert!(hinted((&ira, ma), (&irb, mb), &opts(100_000), &right).all_equal());
}

#[test]
fn the_counts_tell_a_proved_hint_from_a_refuted_one() {
    // The sum and carry hints of the netlist form, and before them a wrong hint: the carry
    // into bit 1 of the subject form against the carry into bit 3 of the netlist form. The
    // wrong hint is asked first on its node and refuted by simulation; the right hints are
    // proved by their truth tables.
    let a = adder(8, false);
    let b = adder(8, true);
    let (sa, sb) = ((&a.ir, a.m), (&b.ir, b.m));
    let mut hints = vec![Hint {
        a: a.carries[0],
        b: b.carries[2],
    }];
    hints.extend(
        a.sums
            .iter()
            .zip(&b.sums)
            .chain(a.carries.iter().zip(&b.carries))
            .map(|(&a, &b)| Hint { a, b }),
    );
    let o = CheckOpts {
        local: true,
        members: sc_check::MEMBER_TRIES,
        ..opts(0)
    };
    let r = hinted(sa, sb, &o, &hints);
    assert!(r.all_equal(), "{r:?}");
    assert_eq!(
        r.hints,
        HintCounts {
            given: 17,
            proved_table: 16,
            proved_sat: 0,
            refuted: 1,
            open: 0,
        },
        "{r:?}"
    );
    // The same check with the wrong hint alone proves nothing by hint.
    let w = hinted(sa, sb, &opts(100_000), &hints[..1]);
    assert_eq!((w.hints.given, w.hints.refuted), (1, 1), "{w:?}");
    assert_eq!(w.hints.proved_table + w.hints.proved_sat, 0, "{w:?}");
}

/// `p` and `q` are the ANDs of 16 inputs each, `y = p & q` and `z = p & !q`: all four are 0 on
/// nearly every random pattern.
fn halves() -> (BitIr, BModuleId, [Lit; 4]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("halves");
    let x: Vec<Lit> = (0..32).map(|i| ir.add_input(m, "x", i).unwrap()).collect();
    let and16 = |ir: &mut BitIr, xs: &[Lit]| {
        xs[1..]
            .iter()
            .fold(xs[0], |acc, &l| ir.and(m, acc, l, None).unwrap())
    };
    let p = and16(&mut ir, &x[..16]);
    let q = and16(&mut ir, &x[16..]);
    let y = ir.and(m, p, q, None).unwrap();
    let z = ir.and(m, p, q.not(), None).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    (ir, m, [p, q, y, z])
}

#[test]
fn different_truth_tables_never_merge() {
    // `p` and `q` are hinted right (their cones have 16 points, so the solver proves them);
    // then `y` of the netlist is hinted with `z`: its cut is the two merged points, the tables
    // `p & q` and `p & !q` differ, and simulation does not tell them apart. Merged on that
    // hint, `y` would be compared with `z` and the check would fail.
    let (ira, ma, [pa, qa, ya, za]) = halves();
    let (irb, mb, [pb, qb, yb, zb]) = halves();
    let pats = sc_check::patterns(opts(0).seed, 32, 1);
    let v = simulate(&ira, ma, &comb_cut(&ira, ma), &pats).unwrap();
    assert_eq!(
        v.node(ya.node()),
        v.node(za.node()),
        "simulation tells y from z"
    );
    let hints = [
        Hint { a: pa, b: pb },
        Hint { a: qa, b: qb },
        Hint { a: za, b: yb },
        Hint { a: ya, b: zb },
    ];
    let r = hinted((&ira, ma), (&irb, mb), &opts(100_000), &hints);
    assert!(r.all_equal(), "{r:?}");
}

/// `y = c ? a & b : a | b` and `z = a & b`. The subject builds `y` as
/// `a (b + !c) + b !c`, with no node `a & b`; the netlist builds it from the cofactors,
/// `c f1 + !c f0` with `f1 = a & b`, the node that drives `z` too.
fn cofactors(netlist: bool) -> (BitIr, BModuleId, Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("cof");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let (y, z) = if netlist {
        let f1 = ir.and(m, a, b, None).unwrap();
        let f0 = or(&mut ir, m, a, b);
        let hi = ir.and(m, c, f1, None).unwrap();
        let lo = ir.and(m, c.not(), f0, None).unwrap();
        (or(&mut ir, m, hi, lo), f1)
    } else {
        let bc = or(&mut ir, m, b, c.not());
        let l = ir.and(m, a, bc, None).unwrap();
        let r = ir.and(m, b, c.not(), None).unwrap();
        let z = ir.and(m, a, b, None).unwrap();
        (or(&mut ir, m, l, r), z)
    };
    ir.add_output(m, "y", 0, y).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    (ir, m, y)
}

#[test]
fn a_node_merged_inside_a_cell_is_not_a_point_of_its_hint() {
    // Structural hashing merges `f1` of the netlist with `z` of the subject. The cone of `y` of
    // the subject does not read `z`, so with `f1` as a point the tables of the hint are not
    // comparable and, with no conflict allowed and no local matching (which also tries the
    // cut through hashed gates), `y` stays open. `f1` has no hint, so it is inside the cell of
    // `y`: the hint is asked over `a`, `b`, `c` and proved.
    let (ira, ma, ya) = cofactors(false);
    let (irb, mb, yb) = cofactors(true);
    let o = CheckOpts {
        local: false,
        members: sc_check::MEMBER_TRIES,
        ..opts(0)
    };
    let plain = hinted((&ira, ma), (&irb, mb), &o, &[]);
    assert!(undecided(&plain) > 0, "{plain:?}");
    let r = hinted((&ira, ma), (&irb, mb), &o, &[Hint { a: ya, b: yb }]);
    assert!(r.all_equal(), "{r:?}");
}

#[test]
fn a_difference_is_found_and_replayed_despite_a_hint() {
    // The netlist swaps `y` and `z`; the hints claim each output equals its partner.
    let (ira, ma, ya, za) = wide(false);
    let (irb, mb, yb, zb) = wide(true);
    let hints = [Hint { a: ya, b: yb }, Hint { a: za, b: zb }];
    let pairs = paired((&ira, ma), (&irb, mb));
    let r = hinted((&ira, ma), (&irb, mb), &opts(100_000), &hints);
    for (k, (_, st)) in r.outputs.iter().enumerate() {
        let OutStatus::Differs(cex) = st else {
            panic!("output {k} is not found to differ: {r:?}");
        };
        // The witness shows the difference (the check replays it too, else `CHK0003`).
        let bits: Vec<bool> = cex.iter().map(|c| c.1).collect();
        let pats = Patterns::from_bits(&bits);
        let cut = |side: usize| sc_check::Cut {
            inputs: pairs
                .inputs
                .iter()
                .map(|p| if side == 0 { p.a } else { p.b })
                .collect(),
            outputs: Vec::new(),
        };
        let va = simulate(&ira, ma, &cut(0), &pats).unwrap();
        let vb = simulate(&irb, mb, &cut(1), &pats).unwrap();
        assert_ne!(
            va.bit(pairs.outputs[k].a.1, 0),
            vb.bit(pairs.outputs[k].b.1, 0)
        );
    }
}

#[test]
fn a_truth_table_proves_only_an_equal_function() {
    // a: y = x0 & x1, z = x0 & !x1. b: w = x0 & x1, its inputs replaced by those of a.
    let mut a = BitIr::new();
    let ma = a.add_module("a");
    let (x0, x1) = (
        a.add_input(ma, "x", 0).unwrap(),
        a.add_input(ma, "x", 1).unwrap(),
    );
    let y = a.and(ma, x0, x1, None).unwrap();
    let z = a.and(ma, x0, x1.not(), None).unwrap();
    let mut b = BitIr::new();
    let mb = b.add_module("b");
    let (u0, u1) = (
        b.add_input(mb, "x", 0).unwrap(),
        b.add_input(mb, "x", 1).unwrap(),
    );
    let w = b.and(mb, u0, u1, None).unwrap();
    let mut enc = Encoder::new(
        Arc::new(LocalIndex::new(&a, ma)),
        Arc::new(LocalIndex::new(&b, mb)),
    );
    enc.replace(u0.node(), x0);
    enc.replace(u1.node(), x1);
    let irs = (&a, &b);
    assert_eq!(table_equal(irs, &enc, w.node(), y, &|_| false), Some(true));
    assert_eq!(
        table_equal(irs, &enc, w.node(), y.not(), &|_| false),
        Some(false)
    );
    assert_eq!(table_equal(irs, &enc, w.node(), z, &|_| false), Some(false));
    assert_eq!(
        table_equal(irs, &enc, w.node(), x0, &|_| false),
        Some(false)
    );
    // A cone that reads a point outside the cut gives no table.
    let x2 = a.add_input(ma, "x", 2).unwrap();
    let v = a.and(ma, y, x2, None).unwrap();
    let enc2 = {
        let mut e = Encoder::new(
            Arc::new(LocalIndex::new(&a, ma)),
            Arc::new(LocalIndex::new(&b, mb)),
        );
        e.replace(u0.node(), x0);
        e.replace(u1.node(), x1);
        e
    };
    assert_eq!(table_equal((&a, &b), &enc2, w.node(), v, &|_| false), None);
}
