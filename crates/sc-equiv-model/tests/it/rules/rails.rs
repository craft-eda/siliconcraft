//! The two rails of gold where operators meet: random graphs, registers with x controls behind
//! clock gates, and a net with several drivers.
//!
//! The reference holds a bit as one of `0`, `1`, `x` (value rail 0, x rail 1) and `z` (value rail
//! 1, x rail 1, read as x by every rule). Its x and its defined values come from the oracles of
//! the clauses in `logic.rs` and `arith.rs`; its value rail is the same oracle on the value rails
//! of the operands. Two properties make this one reference: no x depends on the value rail of an
//! x bit (the oracle reads `x` and `z` alike), and a defined result is the same for every value of
//! the x operand bits, so the oracle on the value rails must agree with it. The value rail of an
//! x bit is free here, so a rule that reads it shows.

#![allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::trivially_copy_pass_by_ref,
    clippy::unwrap_used,
    reason = "small test harness"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_equiv_model::aig::{Aig, AigBuilder, Init, Lit, Trace, eval};
use sc_equiv_model::blast::{Encoding, XLit, comb_fused, comb_z};
use sc_equiv_model::ir::{
    Base, Bit4, Bits4, ClockGate, Edge, Latch, Level, Module, Op, RegName, SelectForm, SigId,
};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};

use Bit4::{One, X, Z, Zero};

use super::arith::{self, Rng};
use super::logic::{
    AND_T, NOT_T, OR_T, XNOR_T, XOR_T, code, cond_ref, dyn_ref, eq_ref, from_bool, idx, known,
    not1, reduce, select_ref, shift_ref, table, truth, two_valued, wild_eq_ref,
};
use super::seq::{B, model};

type Res = Result<(), String>;
type Word = Vec<Bit4>;

// ---- the reference ----------------------------------------------------------------------------

/// The result of an op by its clause: `x` where the clause gives x.
fn clause(op: &Op, a: &[Word], width: u32) -> Word {
    match op {
        Op::Const(c) => c.bits().to_vec(),
        Op::Not => a[0].iter().map(|b| NOT_T[idx(*b)]).collect(),
        Op::And => table(&AND_T, &a[0], &a[1]),
        Op::Or => table(&OR_T, &a[0], &a[1]),
        Op::Xor => table(&XOR_T, &a[0], &a[1]),
        Op::Xnor => table(&XNOR_T, &a[0], &a[1]),
        Op::RedAnd => vec![reduce(&AND_T, &a[0])],
        Op::RedXor => vec![reduce(&XOR_T, &a[0])],
        Op::RedOr => vec![reduce(&OR_T, &a[0])],
        Op::RedNand => vec![not1(reduce(&AND_T, &a[0]))],
        Op::RedNor => vec![not1(reduce(&OR_T, &a[0]))],
        Op::RedXnor => vec![not1(reduce(&XOR_T, &a[0]))],
        Op::TwoState => a[0].iter().map(|b| from_bool(*b == One)).collect(),
        Op::LogNot => vec![not1(truth(&a[0]))],
        Op::LogAnd => vec![AND_T[idx(truth(&a[0]))][idx(truth(&a[1]))]],
        Op::LogOr => vec![OR_T[idx(truth(&a[0]))][idx(truth(&a[1]))]],
        Op::Eq | Op::CaseEq => vec![eq_ref(&a[0], &a[1])],
        Op::Ne | Op::CaseNe => vec![not1(eq_ref(&a[0], &a[1]))],
        Op::WildEq { pattern } => vec![wild_eq_ref(&a[0], pattern.bits())],
        Op::WildNe { pattern } => vec![not1(wild_eq_ref(&a[0], pattern.bits()))],
        Op::Shl | Op::Shr | Op::AShr => shift_ref(op, &a[0], &a[1]),
        Op::Concat => a.iter().rev().flatten().copied().collect(),
        Op::Repl(k) => a[0].repeat(*k as usize),
        Op::Ext { signed, width } => {
            let fill = if *signed { a[0][a[0].len() - 1] } else { Zero };
            let mut r = a[0].clone();
            r.resize(*width as usize, fill);
            r
        }
        Op::Slice { lo, width } => a[0][*lo as usize..(*lo + *width) as usize].to_vec(),
        Op::DynSlice { width, base } => dyn_ref(&a[0], &a[1], *width, *base),
        Op::Mux { .. } => cond_ref(&a[0], &a[1], &a[2]),
        Op::Select { wild, .. } => {
            let items: Vec<(Word, Word)> = a[1..a.len() - 1]
                .chunks(2)
                .map(|p| (p[0].clone(), p[1].clone()))
                .collect();
            select_ref(&a[0], &items, wild, &a[a.len() - 1])
        }
        _ => {
            let t: Vec<Vec<arith::Trit>> = a
                .iter()
                .map(|w| w.iter().map(|b| known(*b)).collect())
                .collect();
            let second: &[arith::Trit] = t.get(1).map_or(&[], Vec::as_slice);
            let r = arith::oracle(op, t[0].len(), &t[0], second);
            (0..width)
                .map(|i| r.map_or(X, |n| from_bool(n >> i & 1 == 1)))
                .collect()
        }
    }
}

/// Both rails of the result of an op. A defined bit that the two-valued operator does not give
/// breaks the reference itself, so it panics.
fn rails(op: &Op, a: &[Word], width: u32) -> Word {
    let want = clause(op, a, width);
    if matches!(op, Op::TwoState) {
        return want;
    }
    let two: Vec<Word> = a.iter().map(|w| two_valued(w)).collect();
    want.iter()
        .zip(clause(op, &two, width))
        .map(|(w, v)| match known(*w) {
            Some(b) => {
                assert_eq!(known(v), Some(b), "{op:?} on {a:?}: no fixed value");
                *w
            }
            None if v == One => Z,
            None => X,
        })
        .collect()
}

/// Both rails of the choice `s ? a : b`.
fn choose(s: Bit4, a: &[Bit4], b: &[Bit4]) -> Word {
    let form = SelectForm::Cond;
    rails(
        &Op::Mux { form },
        &[vec![s], a.to_vec(), b.to_vec()],
        a.len() as u32,
    )
}

fn bitwise(op: &Op, a: Bit4, b: Bit4) -> Bit4 {
    rails(op, &[vec![a], vec![b]], 1)[0]
}

fn draw(rng: &mut Rng, w: usize) -> Word {
    (0..w)
        .map(|_| [Zero, One, Zero, One, X, Z][(rng.next() % 6) as usize])
        .collect()
}

fn show(words: &[Word]) -> String {
    let texts: Vec<String> = words
        .iter()
        .map(|w| Bits4::new(w.clone()).to_string())
        .collect();
    texts.join(" ")
}

// ---- graphs -----------------------------------------------------------------------------------

/// The op number `n` with a result of one bit, over the signals `p` and `q` and the constant `k`.
fn one_bit(rng: &mut Rng, n: u64, signed: bool, [p, q, k]: [SigId; 3]) -> (Op, Vec<SigId>) {
    match n {
        21 => (Op::Eq, vec![p, q]),
        22 => (Op::Ne, vec![p, q]),
        23 => (Op::CaseEq, vec![p, k]),
        24 => {
            let pattern = Bits4::new(vec![One, X]);
            (Op::WildEq { pattern }, vec![p])
        }
        25 => (Op::LogAnd, vec![p, q]),
        26 => (Op::LogOr, vec![p, q]),
        27 => (Op::LogNot, vec![p]),
        28 => (Op::RedAnd, vec![p]),
        29 => (Op::RedXor, vec![p]),
        30 => (Op::Lt { signed }, vec![p, q]),
        31 => (Op::Le { signed }, vec![p, q]),
        32 if signed => (
            Op::Gt {
                signed: rng.next().is_multiple_of(2),
            },
            vec![p, q],
        ),
        32 => (
            Op::Ge {
                signed: rng.next().is_multiple_of(2),
            },
            vec![p, q],
        ),
        33 if signed => (Op::RedOr, vec![p]),
        33 => (Op::RedNor, vec![p]),
        34 if signed => (Op::RedNand, vec![p]),
        34 => (Op::RedXnor, vec![p]),
        35 if signed => (Op::CaseNe, vec![p, q]),
        _ => {
            let pattern = Bits4::new(vec![X, Zero]);
            (Op::WildNe { pattern }, vec![p])
        }
    }
}

/// Two four-state inputs of 2 bits, one of 1 bit and constants, then `n` random nodes. Returns
/// the module, its inputs, and whether a division leaves the value rail of an x bit open.
pub(super) fn graph(rng: &mut Rng, n: u64) -> (B, Vec<SigId>, bool) {
    let mut b = B::new("t");
    let ins = vec![b.sig(2), b.sig(2), b.sig(1)];
    let x = b.konst(Bits4::repeat(X, 2));
    let k = b.konst(Bits4::from_u64(2, rng.next() % 4));
    let mut two = vec![ins[0], ins[1], x, k];
    let mut one = vec![ins[2]];
    let mut open = false;
    for _ in 0..n {
        // The last results more often, so that the graph is deep.
        let any = |rng: &mut Rng| {
            let n = two.len();
            let lo = if rng.next().is_multiple_of(2) {
                n / 2
            } else {
                0
            };
            two[lo + (rng.next() % (n - lo) as u64) as usize]
        };
        let (p, q, r, d) = (any(rng), any(rng), any(rng), any(rng));
        let s = one[(rng.next() % one.len() as u64) as usize];
        let coin = |rng: &mut Rng| rng.next().is_multiple_of(2);
        let form = if coin(rng) {
            SelectForm::Cond
        } else {
            SelectForm::If
        };
        let case = SelectForm::Case;
        let signed = coin(rng);
        // A label is the constant or any signal, so it can be x at run time.
        let (l1, l2) = (any(rng), any(rng));
        let (l1, l2) = (
            if coin(rng) { k } else { l1 },
            if coin(rng) { k } else { l2 },
        );
        let (op, args, w): (Op, Vec<SigId>, u32) = match rng.next() % 40 {
            0 => (Op::And, vec![p, q], 2),
            1 => (Op::Or, vec![p, q], 2),
            2 => (Op::Xor, vec![p, q], 2),
            3 => (Op::Xnor, vec![p, q], 2),
            4 => (Op::Not, vec![p], 2),
            5 | 20 => (Op::Add, vec![p, q], 2),
            6 => (Op::Sub, vec![p, q], 2),
            7 => (Op::Mul, vec![p, q], 2),
            8 => (Op::Shl, vec![p, q], 2),
            9 => (Op::AShr, vec![p, q], 2),
            10..=12 => (Op::Mux { form }, vec![s, p, q], 2),
            13 => (Op::Mux { form }, vec![r, p, q], 2),
            14 => (Op::TwoState, vec![p], 2),
            15 => (Op::Concat, vec![s, s], 2),
            16 => {
                let base = if signed { Base::Up } else { Base::Down };
                (Op::DynSlice { width: 2, base }, vec![p, q], 2)
            }
            17 | 18 => {
                let wild = vec![];
                let args = vec![p, l1, q, l2, r, d];
                (Op::Select { form: case, wild }, args, 2)
            }
            19 => {
                let wild = vec![vec![coin(rng), coin(rng)], vec![coin(rng), coin(rng)]];
                let args = vec![p, l1, q, l2, r, d];
                (Op::Select { form: case, wild }, args, 2)
            }
            n @ 21..=35 => {
                let (op, args) = one_bit(rng, n, signed, [p, q, k]);
                (op, args, 1)
            }
            36 if signed => (Op::Neg, vec![p], 2),
            36 => (Op::Shr, vec![p, q], 2),
            37 if signed => (Op::Repl(2), vec![s], 2),
            37 => {
                let signed = coin(rng);
                (Op::Ext { signed, width: 2 }, vec![s], 2)
            }
            _ if coin(rng) && coin(rng) => {
                open = true;
                if coin(rng) {
                    (Op::Div { signed }, vec![p, q], 2)
                } else {
                    (Op::Mod { signed }, vec![p, q], 2)
                }
            }
            _ => (Op::Slice { lo: 1, width: 1 }, vec![p], 1),
        };
        let out = b.node(op, &args, w);
        if w == 1 {
            one.push(out);
        } else {
            two.push(out);
        }
    }
    (b, ins, open)
}

/// A signal that reads no x source has x rails that are 0 by structure when the x rails of the
/// inputs are: with those at 0 and every other input unknown, a constant propagation through
/// the gates gives 0. The zero latch prune of the search needs this. The sources are an x
/// constant, a slice that can leave the value and a division; `TwoState` ends an x.
fn structural_zero(
    m: &Module,
    aig: &Aig,
    inputs: &BTreeMap<SigId, Vec<XLit>>,
    sigs: &BTreeMap<SigId, Vec<XLit>>,
) -> Result<u32, String> {
    let mut known = vec![None; aig.num_vars() as usize + 1];
    known[0] = Some(false);
    for b in inputs.values().flatten() {
        known[b.x.var() as usize] = Some(false);
    }
    let at = |known: &[Option<bool>], l: Lit| known[l.var() as usize].map(|v| v ^ l.is_negated());
    for (v, a, b) in aig.ands() {
        known[v as usize] = match (at(&known, a), at(&known, b)) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), Some(true)) => Some(true),
            _ => None,
        };
    }
    let mut from_source = BTreeSet::new();
    let mut checked = 0;
    for n in &m.nodes {
        let source = match &n.op {
            Op::TwoState => false,
            Op::Const(c) => c.bits().contains(&X),
            Op::DynSlice { .. } | Op::Div { .. } | Op::Mod { .. } => true,
            _ => n.args.iter().any(|a| from_source.contains(a)),
        };
        if source {
            from_source.insert(n.out);
            continue;
        }
        for (i, b) in sigs.get(&n.out).into_iter().flatten().enumerate() {
            checked += 1;
            if at(&known, b.x) != Some(false) {
                return Err(format!(
                    "{:?} bit {i} has an x rail that is not 0 by structure without an x source",
                    n.op
                ));
            }
        }
    }
    Ok(checked)
}

/// Random graphs of every kind of op, with sums that fuse: every signal that has bits holds both
/// rails of the reference, for operand bits whose value rail under an x is 0 or 1.
pub fn check_graphs(rules: &Rules) -> Res {
    const PATTERNS: usize = 32;
    let mut rng = Rng(0x7261_696c);
    let (mut undefined, mut fused, mut refused, mut zero) = (0u32, 0u32, 0u32, 0u32);
    for round in 0..5000 {
        let n = 3 + rng.next() % 8;
        let (b, ins, open) = graph(&mut rng, n);
        let m = b.0;
        let last = m.nodes.last().unwrap().out;
        let mut aig = AigBuilder::new();
        let mut inputs = BTreeMap::new();
        for s in &ins {
            let bits: Vec<XLit> = (0..m.sigs[s.index()].width)
                .map(|k| XLit {
                    v: aig.input(format!("v{}_{k}", s.0)),
                    x: aig.input(format!("x{}_{k}", s.0)),
                })
                .collect();
            inputs.insert(*s, bits);
        }
        // The last signal is read from outside, the others only by nodes. An x constant that
        // is a label is refused.
        let Ok(out) = comb_fused(&m, Encoding::Dual, rules, &mut aig, &inputs, &[last]) else {
            refused += 1;
            continue;
        };
        fused += u32::from(m.nodes.iter().any(|n| !out.sigs.contains_key(&n.out)));
        let draws: Vec<Vec<Word>> = (0..PATTERNS)
            .map(|_| {
                ins.iter()
                    .map(|s| draw(&mut rng, m.sigs[s.index()].width as usize))
                    .collect()
            })
            .collect();
        let steps = draws
            .iter()
            .map(|d| {
                d.iter()
                    .flatten()
                    .flat_map(|b| [code(*b).0, code(*b).1])
                    .collect()
            })
            .collect();
        let aig = aig.finish().map_err(|e| e.to_string())?;
        zero += structural_zero(&m, &aig, &inputs, &out.sigs)
            .map_err(|e| format!("graph {round}: {e}"))?;
        let init = Vec::new();
        let ev = eval(&aig, &Trace { init, steps });
        for (t, d) in draws.iter().enumerate() {
            let mut want: BTreeMap<SigId, Word> =
                ins.iter().copied().zip(d.iter().cloned()).collect();
            for n in &m.nodes {
                let a: Vec<Word> = n.args.iter().map(|s| want[s].clone()).collect();
                let w = rails(&n.op, &a, m.sigs[n.out.index()].width);
                let bits = out.sigs.get(&n.out).map_or(&[][..], Vec::as_slice);
                for (i, (b, w)) in bits.iter().zip(&w).enumerate() {
                    let (v, x) = code(*w);
                    let got = (ev.value(t, b.v), ev.value(t, b.x));
                    undefined += u32::from(x);
                    if got.1 != x || (got.0 != v && !(x && open)) {
                        return Err(format!(
                            "graph {round} {:?}, inputs {}: {:?} on {} bit {i} has the rails \
                             {got:?}, the reference {:?}",
                            m.nodes.iter().map(|n| &n.op).collect::<Vec<_>>(),
                            show(d),
                            n.op,
                            show(&a),
                            (v, x)
                        ));
                    }
                }
                want.insert(n.out, w);
            }
        }
    }
    if undefined < 10_000 || fused < 50 || refused > 1500 || zero < 10_000 {
        return Err(format!(
            "{undefined} x bits, {fused} graphs with a fused sum, {refused} refused, {zero} bits \
             without an x source"
        ));
    }
    Ok(())
}

/// The other value rail changes no x rail and no defined bit, on random graphs.
pub fn check_known_bits(rules: &Rules) -> Res {
    use sc_equiv_model::rules::ValueRail;
    let mut rng = Rng(0x6b6e_6f77);
    let mut other = 0u32;
    for round in 0..3000 {
        let n = 3 + rng.next() % 8;
        let (b, ins, _) = graph(&mut rng, n);
        let m = b.0;
        let last = m.nodes.last().unwrap().out;
        let mut aig = AigBuilder::new();
        let mut inputs = BTreeMap::new();
        for s in &ins {
            let bits: Vec<XLit> = (0..m.sigs[s.index()].width)
                .map(|k| XLit {
                    v: aig.input(format!("v{}_{k}", s.0)),
                    x: aig.input(format!("x{}_{k}", s.0)),
                })
                .collect();
            inputs.insert(*s, bits);
        }
        let known = rules.with_value_rail(ValueRail::KnownBits);
        let mut blast = |r: &Rules| comb_fused(&m, Encoding::Dual, r, &mut aig, &inputs, &[last]);
        let (Ok(a), Ok(b)) = (blast(rules), blast(&known)) else {
            continue;
        };
        let steps: Vec<Vec<bool>> = (0..32)
            .map(|_| (0..aig.num_inputs()).map(|_| rng.next() % 2 == 1).collect())
            .collect();
        let n = steps.len();
        let aig = aig.finish().map_err(|e| e.to_string())?;
        let ev = eval(
            &aig,
            &Trace {
                init: vec![],
                steps,
            },
        );
        for (s, bits) in &a.sigs {
            for (i, (p, q)) in bits.iter().zip(&b.sigs[s]).enumerate() {
                for t in 0..n {
                    let (pv, px) = (ev.value(t, p.v), ev.value(t, p.x));
                    let (qv, qx) = (ev.value(t, q.v), ev.value(t, q.x));
                    if px != qx || (!px && pv != qv) {
                        return Err(format!(
                            "graph {round}: signal {} bit {i} is {:?} and {:?}",
                            s.0,
                            (pv, px),
                            (qv, qx)
                        ));
                    }
                    other += u32::from(pv != qv);
                }
            }
        }
    }
    if other < 1000 {
        return Err(format!(
            "the two rails differ under an x {other} times only"
        ));
    }
    Ok(())
}

// ---- registers and clock gates ----------------------------------------------------------------

/// One bit whose rails the inputs set: `s ? g ^ x : d` is x with the value rail `g` while `s` is
/// 1, and `d` else. The inputs are `s`, `g` and `d`, in this order.
fn control(b: &mut B, name: &str) -> SigId {
    let s = b.input(&format!("{name}_s"), 1);
    let g = b.input(&format!("{name}_g"), 1);
    let d = b.input(&format!("{name}_d"), 1);
    let x = b.konst(Bits4::repeat(X, 1));
    let dirty = b.node(Op::Xor, &[g, x], 1);
    let form = SelectForm::Cond;
    b.node(Op::Mux { form }, &[s, dirty, d], 1)
}

/// The names of the controls of [`register`], in the order of the inputs: the data, the enable,
/// the synchronous and the asynchronous reset (active low), the two enables of the gate, the
/// enable of the upper gate and bit 0 of the asynchronous reset value.
const CONTROLS: [&str; 9] = ["d0", "d1", "en", "srst", "arst", "gen", "gte", "up", "rv"];

/// The initial value of the register, and its synchronous reset value.
const INIT: [Bit4; 2] = [Zero, X];
const SYNC_VALUE: [Bit4; 2] = [One, X];

/// A register of two bits with every control, behind a clock gate (`en | te`) that is itself
/// behind a gate in the latch form.
fn register() -> (B, SigId) {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let c: Vec<SigId> = CONTROLS.iter().map(|n| control(&mut b, n)).collect();
    let d = b.node(Op::Concat, &[c[1], c[0]], 2);
    let zero = b.konst(Bits4::from_u64(1, 0));
    let rv = b.node(Op::Concat, &[zero, c[8]], 2);
    let latch = b.sig(1);
    b.0.latches.push(Latch {
        name: RegName(vec![]),
        en: clk,
        en_level: Level::Low,
        d: c[7],
        q: latch,
    });
    let up = b.node(Op::And, &[clk, latch], 1);
    let gclk = b.sig(1);
    b.0.clock_gates.push(ClockGate {
        clk: up,
        en: c[5],
        te: c[6],
        gclk,
    });
    let (r, q) = b.reg(gclk, d, 2);
    let reg = &mut b.0.regs[r];
    reg.init = Some(Bits4::new(INIT.to_vec()));
    reg.en = Some(c[2]);
    reg.sync_rst = Some((c[3], Bits4::new(SYNC_VALUE.to_vec())));
    reg.async_rst = Some((c[4], Level::Low, rv));
    b.output("q", q);
    (b, q)
}

/// Random runs of [`register`] with controls that are 0, 1 or x with either value rail: the
/// output holds both rails of the reference in every step.
///
/// The reference (section "State" of the semantics page): the output is `reset ? reset value :
/// stored`; the next value is the data or, without the enable, the stored value; then the
/// synchronous reset value; then the stored value without a clock edge; then the asynchronous
/// reset value. Each choice is a conditional, and the edge is the `and` of the gates.
pub fn check_registers(rules: &Rules) -> Res {
    const STEPS: usize = 8;
    let (b, q) = register();
    let m = model(vec![b.0]);
    let clock = ClockSpec::One {
        port: "clk".to_owned(),
        edge: Edge::Pos,
    };
    let text = |d: Vec<sc_api::diag::Diagnostic>| d[0].message.clone();
    let nets = clock_nets_with(&m, &clock, rules).map_err(text)?;
    let mut aig = AigBuilder::new();
    let enc = one_clock(&m, &nets, Encoding::Dual, rules, &mut aig).map_err(text)?;
    let aig = aig.finish().map_err(|e| e.to_string())?;
    let lits = &enc.sigs[&q];
    let mut rng = Rng(0x7265_6773);
    let mut seen = [0u32; 4];
    for run in 0..1000 {
        let mut draws: Vec<Word> = (0..STEPS).map(|_| draw(&mut rng, CONTROLS.len())).collect();
        for c in &mut draws {
            // The resets are off most of the time.
            if !rng.next().is_multiple_of(4) {
                c[3] = Zero;
            }
            if !rng.next().is_multiple_of(4) {
                c[4] = One;
            }
        }
        let steps: Vec<Vec<bool>> = draws
            .iter()
            .map(|c| {
                c.iter()
                    .flat_map(|b| {
                        let (v, x) = code(*b);
                        // The input that the control does not show is noise.
                        let noise = rng.next().is_multiple_of(2);
                        if x {
                            [true, v, noise]
                        } else {
                            [false, noise, v]
                        }
                    })
                    .collect()
            })
            .collect();
        let init = aig.latches().iter().map(|l| l.init == Init::One).collect();
        let ev = eval(&aig, &Trace { init, steps });
        let mut stored = INIT.to_vec();
        for (t, c) in draws.iter().enumerate() {
            let rv = [c[8], Zero];
            let reset = rails(&Op::Not, &[vec![c[4]]], 1)[0];
            let want = choose(reset, &rv, &stored);
            for (i, (b, w)) in lits.iter().zip(&want).enumerate() {
                let got = (ev.value(t, b.v), ev.value(t, b.x));
                seen[idx(*w)] += 1;
                if got != code(*w) {
                    return Err(format!(
                        "run {run}, step {t}, {CONTROLS:?} {}: bit {i} has the rails {got:?}, the \
                         reference {:?}",
                        show(&draws[..=t]),
                        code(*w)
                    ));
                }
            }
            let next = choose(c[2], &c[..2], &stored);
            let next = choose(c[3], &SYNC_VALUE, &next);
            let open = bitwise(&Op::Or, c[5], c[6]);
            let edge = bitwise(&Op::And, c[7], open);
            let next = choose(edge, &next, &stored);
            stored = choose(reset, &rv, &next);
        }
    }
    if seen.iter().any(|n| *n < 500) {
        return Err(format!("0, 1, x and z were seen {seen:?} times"));
    }
    Ok(())
}

// ---- three-state nets -------------------------------------------------------------------------

/// Two drivers and an undriven source of one net, every value of both rails of the enables and the
/// data. IEEE 1800-2023 6.6.1, Table 6-2: the net is driven when some enable is 1 and unknown
/// when none is 1 and some is x. Its value is x when no driver may drive, when a driver that may
/// drive has an x enable or x data, or when two such drivers disagree. The value rail is the or
/// of the value rails of the drivers that may drive.
pub fn check_three_state_net(rules: &Rules) -> Res {
    const ALL: [Bit4; 4] = [Zero, One, X, Z];
    let mut b = B::new("t");
    let i: Vec<SigId> = (0..4).map(|_| b.sig(1)).collect();
    let p = b.node(Op::Tristate { en: i[0], d: i[1] }, &[], 1);
    let q = b.node(Op::Tristate { en: i[2], d: i[3] }, &[], 1);
    let u = b.node(Op::Undriven, &[], 1);
    let net = b.node(Op::Resolve, &[p, q, u], 1);
    let mut aig = AigBuilder::new();
    let inputs: BTreeMap<SigId, Vec<XLit>> = i
        .iter()
        .map(|s| {
            let v = aig.input(format!("v{}", s.0));
            let x = aig.input(format!("x{}", s.0));
            (*s, vec![XLit { v, x }])
        })
        .collect();
    let no_z = BTreeMap::new();
    let out =
        comb_z(&b.0, Encoding::Dual, rules, &mut aig, &inputs, &no_z).map_err(|e| e.to_string())?;
    let aig = aig.finish().map_err(|e| e.to_string())?;
    let cases: Vec<[Bit4; 4]> = (0..256usize)
        .map(|n| [0, 2, 4, 6].map(|k| ALL[n >> k & 3]))
        .collect();
    let steps = cases
        .iter()
        .map(|c| c.iter().flat_map(|b| [code(*b).0, code(*b).1]).collect())
        .collect();
    let init = Vec::new();
    let ev = eval(&aig, &Trace { init, steps });
    for (t, c) in cases.iter().enumerate() {
        let drivers = [(c[0], c[1]), (c[2], c[3])];
        let on = drivers.iter().any(|(en, _)| *en == One);
        let unsure = drivers.iter().any(|(en, _)| known(*en).is_none());
        // The data of the drivers that may drive: x with its value rail for an x enable.
        let may: Vec<Bit4> = drivers
            .iter()
            .filter(|(en, _)| *en != Zero)
            .map(|(en, d)| match (en, code(*d).0) {
                (One, _) => *d,
                (_, false) => X,
                (_, true) => Z,
            })
            .collect();
        let x = may.is_empty()
            || may.iter().any(|d| known(*d).is_none())
            || may.iter().any(|d| *d != may[0]);
        let v = may.iter().any(|d| code(*d).0);
        let (value, drive) = (out.sigs[&net][0], out.drives[&net][0]);
        let got = [value.v, value.x, drive.v, drive.x].map(|l| ev.value(t, l));
        let want = [v, x, on, !on && unsure];
        if got != want {
            return Err(format!(
                "enable and data of the two drivers {c:?}: value, x, driven, unknown are {got:?}, \
                 the reference gives {want:?}"
            ));
        }
    }
    Ok(())
}
