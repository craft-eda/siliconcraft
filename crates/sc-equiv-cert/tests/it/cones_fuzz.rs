//! Random proofs of a section: one with a false step is refused.
//!
//! A section has a few leaves, random gates and random steps of every rule, many of them equal by
//! chance or by choice. The truth tables of its nodes say which steps are true. The claim of the
//! design has nothing to do with the section, so the checker refuses the proof (`Refusal::Proof`) or
//! gets to the claim (`Refusal::Open`), and then every step has to be true.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "test code: small random graphs"
)]

use crate::Dpll;
use sc_equiv_cert::aiger::Aig;
use sc_equiv_cert::cones::design::Design;
use sc_equiv_cert::cones::file::{
    Adder, Certificate, Choices, Claims, Compare, Compared, Cut, Linear, Parity, Rule, Section,
    Step, Word,
};
use sc_equiv_cert::cones::logic::Name;
use sc_equiv_cert::cones::{Options, Refusal, check};

struct R(u64);
impl R {
    fn n(&mut self, n: u32) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(0x5851_F42D_4C95_7F2D)
            .wrapping_add(0x1405_7B7E_F767_814F);
        ((self.0 >> 35) % u64::from(n)) as u32
    }
}
/// The truth tables of the leaves.
const M: [u32; 4] = [0xAAAA, 0xCCCC, 0xF0F0, 0xFF00];

fn val(t: &[u32], l: u32) -> u32 {
    (t[(l >> 1) as usize] ^ if l & 1 == 1 { 0xFFFF } else { 0 }) & 0xFFFF
}
fn push(s: &mut Section, t: &mut Vec<u32>, x: bool, a: u32, b: u32) -> u32 {
    let v = if x {
        val(t, a) ^ val(t, b)
    } else {
        val(t, a) & val(t, b)
    };
    s.gates.push((x, [a, b]));
    t.push(v);
    2 * (t.len() as u32 - 1)
}
fn list(r: &mut R, leaves: u32, n: u32) -> Vec<u32> {
    if r.n(2) == 0 {
        (leaves + 1..n).collect()
    } else {
        (0..r.n(5)).map(|_| r.n(n)).collect()
    }
}

/// A random section without steps.
struct Logic {
    section: Section,
    /// The truth table of each node.
    tables: Vec<u32>,
    leaves: u32,
    /// The gates of multiplexers: the output, the two products and the XOR of the data.
    muxes: Vec<[u32; 4]>,
}

fn logic(r: &mut R) -> Logic {
    let leaves = 2 + r.n(3);
    let mut section = Section {
        leaves: (0..leaves).map(|k| Name::Input(k, 0)).collect(),
        ..Section::default()
    };
    let mut tables: Vec<u32> = vec![0];
    tables.extend(&M[..leaves as usize]);
    let mut muxes = vec![];
    let (s, t) = (&mut section, &mut tables);
    for _ in 0..4 + r.n(8) {
        let e = 2 * t.len() as u32;
        let (a, b) = (r.n(e), r.n(e));
        if r.n(5) == 0 {
            let q = r.n(e);
            let sel = r.n(e);
            let d = push(s, t, true, a, b);
            let p = if r.n(3) == 0 { q ^ 1 } else { d ^ r.n(2) };
            let q = if r.n(2) == 0 { q } else { a ^ r.n(2) };
            let on = push(s, t, false, sel, p);
            let off = push(s, t, false, q, sel ^ 1 ^ u32::from(r.n(8) == 0));
            let g = push(s, t, false, on ^ 1, off ^ 1);
            muxes.push([g >> 1, on >> 1, off >> 1, d >> 1]);
        } else {
            let x = r.n(2) == 0;
            push(s, t, x, a, b);
        }
    }
    Logic {
        section,
        tables,
        leaves,
        muxes,
    }
}

/// Two literals, most often two with one table.
fn pair(r: &mut R, t: &[u32]) -> (u32, u32) {
    let n = 2 * t.len() as u32;
    let (a, b) = (r.n(n), r.n(n));
    if r.n(4) == 0 {
        return (a, b);
    }
    let from = r.n(n);
    let same = (0..n).map(|i| (from + i) % n);
    let mut same = same.filter(|c| *c != a && val(t, *c) == val(t, a));
    (a, same.next().unwrap_or(b))
}

/// The rule number `kind` for step `k`, `a = b`, with its entry in the section.
fn rule(r: &mut R, l: &mut Logic, (a, b): (u32, u32), kind: u32, k: u32) -> Rule {
    let (n, leaves) = (l.tables.len() as u32, l.leaves);
    let s = &mut l.section;
    match kind {
        0 => Rule::Hash(match r.n(3) {
            0 => 0,
            1 => b >> 1,
            _ => r.n(n),
        }),
        1 => {
            let gates = [list(r, leaves, n), list(r, leaves, n)];
            let points = if r.n(2) == 0 {
                (1..=leaves).collect()
            } else {
                (0..r.n(7)).map(|_| r.n(n)).collect()
            };
            s.cuts.push(Cut { points, gates });
            Rule::Table(s.cuts.len() as u32 - 1)
        }
        2 => Rule::Sat,
        3 => {
            let p = parity(r, l, (a, b));
            l.section.parities.push(p);
            Rule::Parity(l.section.parities.len() as u32 - 1)
        }
        _ => {
            s.words.push(word(r, n, (a, b), k));
            Rule::Word(s.words.len() as u32 - 1)
        }
    }
}

fn parity(r: &mut R, l: &Logic, (a, b): (u32, u32)) -> Parity {
    let (n, leaves, s, muxes) = (l.tables.len() as u32, l.leaves, &l.section, &l.muxes);
    let mut p = Parity::default();
    let of = |s: &Section, g: u32| s.gates[(g - leaves - 1) as usize];
    if r.n(2) == 0 || muxes.is_empty() {
        for _ in 0..r.n(4) {
            let g = leaves + 1 + r.n(n - leaves - 1);
            let (x, [u, v]) = of(s, g);
            if x {
                p.gates.push(Linear::Xor(g));
                p.rest.extend([[1, 2 * g], [1, u], [1, v]]);
            } else {
                p.gates.push(Linear::And(g));
                p.rest.extend([[1, 2 * g], [u, v]]);
            }
        }
        // Often without the rest that makes the sum 0: the equations alone.
        if r.n(3) != 0 {
            p.rest.extend([[1, a], [1, b]]);
        }
    } else {
        // `g = !(q ^ s r)` with a guessed `r`: a wrong equation would match a wrong guess,
        // and `a ^ b` alone is then the rest.
        let m = muxes[r.n(muxes.len() as u32) as usize];
        let [g, on, off, data] = m;
        let mux = r.n(2) == 0;
        let (sel, q) = (of(s, on).1[0], of(s, off).1[0]);
        let w = of(s, data).1[r.n(2) as usize] ^ r.n(2);
        if mux {
            p.gates.push(Linear::Mux { g, on, off, data });
            p.rest.extend([[1, 2 * g + 1], [1, q], [sel, w]]);
        } else {
            p.gates.push(Linear::XorOfAnds { g, on, off });
            p.rest.extend([[1, 2 * g + 1], [1, q], [1, sel]]);
        }
        p.rest.extend([[1, a], [1, b]]);
    }
    if r.n(6) == 0 {
        p.rest.pop();
    }
    p
}

fn word(r: &mut R, n: u32, (a, b): (u32, u32), k: u32) -> Word {
    let after = if r.n(6) == 0 { r.n(8) } else { r.n(k + 1) };
    let mut w = Word {
        after,
        bits: vec![[a, b]],
        adders: vec![],
    };
    for _ in 0..r.n(3) {
        let c = r.n(2 * n);
        let at = r.n(w.bits.len() as u32 + 1) as usize;
        w.bits.insert(at, [c, c]);
    }
    if r.n(2) == 0 {
        let i = w.bits.iter().position(|x| *x == [a, b]).unwrap();
        let z = if r.n(2) == 0 { r.n(2) } else { r.n(2 * n) };
        let of = [r.n(2 * n), r.n(2 * n), z];
        let plus = [1u64 << i, 0, 0, 0];
        let minus = [(1u64 << i).wrapping_neg(), !0, !0, !0];
        let carry = r.n(2) == 0;
        let mut add = |out: u32, times| {
            w.adders.push(Adder {
                carry,
                out,
                of,
                gate: out >> 1,
                times,
            });
        };
        // `a = f(of)` and `b = f(of)`: one of them is often wrong.
        add(a, plus);
        add(b, minus);
    }
    w
}

/// A design with one claim, which no section has to do with.
fn design() -> Design {
    let claims = Claims {
        undefined: Vec::new(),
        ports: vec![1],
        compares: vec![Compare {
            kind: Compared::Output(0),
            gold: 2,
            undefined: 0,
            netlist: 0,
        }],
        ..Claims::default()
    };
    let aig = Aig {
        inputs: 1,
        ..Aig::default()
    };
    Design::new(aig, claims).unwrap()
}

#[test]
fn a_false_step_is_never_accepted() {
    let runs: u64 = std::env::var("SC_CONES_RUNS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20000);
    let d = design();
    let (mut accepted, mut longer, mut false_lists) = (0u64, 0u64, 0u64);
    let mut used = [0u64; 5];
    for seed in 0..runs {
        let r = &mut R(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x4D);
        let mut l = logic(r);
        let mut bad = false;
        let mut kinds = vec![];
        for k in 0..=r.n(6) {
            let (a, b) = pair(r, &l.tables);
            bad |= val(&l.tables, a) != val(&l.tables, b);
            let kind = r.n(5);
            kinds.push(kind as usize);
            let by = rule(r, &mut l, (a, b), kind, k);
            l.section.steps.push(Step { a, b, by });
        }
        let s = l.section;
        let c = Certificate {
            choices: Choices::default(),
            map: vec![],
            flops: vec![],
            facts: vec![],
            sections: vec![s.clone()],
        };
        false_lists += u64::from(bad);
        let opts = Options {
            threads: 1,
            ..Options::default()
        };
        match check(&d, &c, &Dpll::default(), &opts) {
            Err(Refusal::Proof(..)) => {}
            Err(Refusal::Open(..)) => {
                assert!(!bad, "seed {seed}: a false step is accepted: {s:?}");
                accepted += 1;
                longer += u64::from(s.steps.len() > 2);
                for k in kinds {
                    used[k] += 1;
                }
            }
            other => panic!("seed {seed}: {other:?} {s:?}"),
        }
    }
    println!("{accepted} accepted, {longer} of them long, {false_lists} false, by rule {used:?}");
    assert!(accepted > runs / 50 && false_lists > runs / 4);
    assert!(used.iter().all(|n| *n > runs / 200), "{used:?}");
}
