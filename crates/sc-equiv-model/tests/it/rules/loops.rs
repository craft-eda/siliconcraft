//! The loop check and the order of the cycles of words against a reading of the nodes that is written
//! here: a model that passes has one value for each signal, whatever value a cycle starts from, and
//! the encoding has that value.

#![allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::trivially_copy_pass_by_ref,
    clippy::unwrap_used,
    reason = "small test harness"
)]

use sc_equiv_model::aig::{AigBuilder, Trace, eval};
use sc_equiv_model::blast::Encoding;
use sc_equiv_model::ir::{Bit4, Bits4, Module, Node, Op, SelectForm, SigId};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
use sc_equiv_model::verify::verify_under;

use super::seq::{B, Res, model};

/// A bit: 0, 1 or x.
type Trit = Option<bool>;

const IF: Op = Op::Mux {
    form: SelectForm::If,
};

/// A constant from its text, the highest bit first.
fn bits4(text: &str) -> Bits4 {
    let bit = |c| match c {
        '0' => Bit4::Zero,
        '1' => Bit4::One,
        _ => Bit4::X,
    };
    Bits4::new(text.chars().rev().map(bit).collect())
}

fn slice(b: &mut B, s: SigId, lo: u32, width: u32) -> SigId {
    b.node(Op::Slice { lo, width }, &[s], width)
}

/// `s` with bit `j` replaced by `v`, as a partial assignment writes it.
fn patch(b: &mut B, s: SigId, j: u32, v: SigId) -> SigId {
    let w = b.0.sigs[s.index()].width;
    let mut parts = Vec::new();
    if j + 1 < w {
        parts.push(slice(b, s, j + 1, w - j - 1));
    }
    parts.push(v);
    if j > 0 {
        parts.push(slice(b, s, 0, j));
    }
    b.node(Op::Concat, &parts, w)
}

fn case_of(sel: SigId, items: &[(SigId, SigId)], default: SigId) -> (Op, Vec<SigId>) {
    let mut args = vec![sel];
    args.extend(items.iter().flat_map(|(l, v)| [*l, *v]));
    args.push(default);
    let op = Op::Select {
        form: SelectForm::Case,
        wild: Vec::new(),
    };
    (op, args)
}

/// Requires that the one message is a loop, or that there is none.
fn expect(b: B, rules: &Rules, loops: bool, what: &str) -> Res {
    let found = match verify_under(&model(vec![b.0]), rules) {
        Ok(()) => Vec::new(),
        Err(d) => d,
    };
    let codes: Vec<&str> = found.iter().map(|d| d.code().as_str()).collect();
    if codes == if loops { vec!["EQV0303"] } else { vec![] } {
        Ok(())
    } else {
        Err(format!("{what}: expected a loop: {loops}, found {found:?}"))
    }
}

/// The ways an arm can have the bit of the other arm.
const SAME: [&str; 7] = [
    "patch", "extend", "repeat", "constant", "choice", "select", "no items",
];
/// The ways an arm can have another bit there.
const OTHER: [&str; 6] = [
    "inverted",
    "other bit",
    "other constant",
    "x constants",
    "one item",
    "inner choice",
];

/// `y = go ? a : e` with `go` made from `y[1]`. Bit 1 of `a` and `e` is one bit (`SAME`), or not
/// (`OTHER`).
fn cycle(form: &str) -> B {
    let mut b = B::new("top");
    let i = b.input("i", 2);
    let c = b.input("c", 1);
    let y = b.sig(2);
    let pop = slice(&mut b, y, 1, 1);
    let go = b.node(Op::And, &[pop, c], 1);
    let zero = b.konst(Bits4::from_u64(1, 0));
    let hi = slice(&mut b, i, 1, 1);
    let lo = slice(&mut b, i, 0, 1);
    let inv = b.node(Op::Not, &[i], 2);
    let ext = |signed| Op::Ext { signed, width: 2 };
    let two = |b: &mut B, x: &str| b.konst(bits4(x));
    let (a, e) = match form {
        "patch" => (patch(&mut b, i, 0, zero), i),
        "extend" => (
            b.node(ext(true), &[hi], 2),
            b.node(Op::Concat, &[hi, lo], 2),
        ),
        "repeat" => (b.node(Op::Repl(2), &[hi], 2), i),
        "constant" => (b.node(ext(false), &[hi], 2), two(&mut b, "01")),
        // A choice below that itself leaves the bit alone.
        "choice" => {
            let low = patch(&mut b, i, 0, c);
            let m = b.node(IF, &[go, low, i], 2);
            (patch(&mut b, m, 0, zero), m)
        }
        "select" | "one item" | "no items" => {
            let one = b.konst(Bits4::from_u64(1, 1));
            let low = patch(&mut b, i, 0, zero);
            let item = if form == "one item" { inv } else { low };
            let default = if form == "no items" { low } else { i };
            let (op, args) = case_of(go, &[(zero, low), (one, item)], default);
            b.0.nodes.push(Node { op, args, out: y });
            b.output("y", y);
            return b;
        }
        "inverted" => (inv, i),
        "other bit" => (b.node(Op::Repl(2), &[lo], 2), i),
        "other constant" => (two(&mut b, "10"), two(&mut b, "00")),
        // Two unknown bits are two values.
        "x constants" => (two(&mut b, "x0"), two(&mut b, "x1")),
        "inner choice" => {
            let m = b.node(IF, &[c, inv, i], 2);
            (patch(&mut b, m, 0, zero), i)
        }
        _ => unreachable!(),
    };
    b.0.nodes.push(Node {
        op: IF,
        args: vec![go, a, e],
        out: y,
    });
    b.output("y", y);
    b
}

/// A bit that every arm of a choice has from one place does not read the choice (11.4.11, Table 11-20:
/// a bit merged with itself is itself).
pub fn check_a_bit_that_every_arm_keeps_is_no_loop(rules: &Rules) -> Res {
    SAME.iter()
        .try_for_each(|f| expect(cycle(f), rules, false, f))
}

/// A bit that one arm has from elsewhere reads the choice.
pub fn check_a_bit_that_an_arm_changes_is_a_loop(rules: &Rules) -> Res {
    OTHER
        .iter()
        .try_for_each(|f| expect(cycle(f), rules, true, f))
}

/// The edges to the arms stay: a bit that is copied in a ring through choices of one value is a loop.
pub fn check_a_ring_of_choices_of_one_value_is_a_loop(rules: &Rules) -> Res {
    for swap in [false, true] {
        let mut b = B::new("top");
        let c = b.input("c", 1);
        let (p, q) = (b.sig(1), b.sig(1));
        for (from, out) in if swap {
            [(q, p), (p, q)]
        } else {
            [(p, q), (q, p)]
        } {
            let copy = b.node(Op::Concat, &[from], 1);
            b.0.nodes.push(Node {
                op: IF,
                args: vec![c, copy, from],
                out,
            });
        }
        b.output("q", q);
        expect(b, rules, true, "a ring of two choices")?;
    }
    // One choice of its own output, and wiring alone.
    let mut b = B::new("top");
    let c = b.input("c", 1);
    let (p, q) = (b.sig(1), b.sig(1));
    b.0.nodes.push(Node {
        op: Op::Concat,
        args: vec![p],
        out: p,
    });
    b.0.nodes.push(Node {
        op: IF,
        args: vec![c, p, p],
        out: q,
    });
    b.output("q", q);
    expect(b, rules, true, "wiring of itself")
}

// ---- random cycles -----------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }
}

/// A module whose signals read each other in any order: choices between a word and the word with one
/// bit replaced, and small logic.
fn random_cycle(r: &mut Rng) -> Module {
    const W: u32 = 3;
    let mut b = B::new("top");
    let i = b.input("i", W);
    let c = b.input("c", 1);
    let words: Vec<SigId> = (0..2 + r.below(3)).map(|_| b.sig(W)).collect();
    let x = b.konst(bits4("x"));
    let zero = b.konst(Bits4::from_u64(1, 0));
    for (k, w) in words.iter().enumerate() {
        // The word below is mostly the input or an earlier word, so that not every module is a loop.
        let base = match r.below(8) {
            0 => words[r.below(words.len())],
            1..=3 if k > 0 => words[r.below(k)],
            _ => i,
        };
        let one_bit = |b: &mut B, r: &mut Rng| {
            let from = [i, words[r.below(words.len())], words[r.below(words.len())]];
            let s = slice(b, from[r.below(3)], r.below(W as usize) as u32, 1);
            match r.below(6) {
                0 => c,
                1 => x,
                2 => b.node(Op::Not, &[s], 1),
                3 => b.node(Op::And, &[s, c], 1),
                4 => b.node(Op::Xor, &[s, c], 1),
                _ => s,
            }
        };
        let arm = |b: &mut B, r: &mut Rng| {
            let j = r.below(W as usize) as u32;
            match r.below(6) {
                0 => base,
                1 => patch(b, base, j, zero),
                _ => {
                    let v = one_bit(b, r);
                    patch(b, base, j, v)
                }
            }
        };
        let sel = one_bit(&mut b, r);
        let (p, q) = (arm(&mut b, r), arm(&mut b, r));
        let (op, args) = if r.below(2) == 0 {
            (IF, vec![sel, p, q])
        } else {
            let label = if r.below(3) == 0 {
                slice(&mut b, words[r.below(words.len())], 0, 1)
            } else {
                zero
            };
            let v = arm(&mut b, r);
            case_of(sel, &[(label, p), (c, q)], v)
        };
        b.0.nodes.push(Node { op, args, out: *w });
    }
    for (k, w) in words.iter().enumerate() {
        b.output(&format!("w{k}"), *w);
    }
    // The order of the nodes is free.
    for k in (1..b.0.nodes.len()).rev() {
        b.0.nodes.swap(k, r.below(k + 1));
    }
    b.0
}

fn merge(all: &[Vec<Trit>]) -> Vec<Trit> {
    (0..all[0].len())
        .map(|j| all[0][j].filter(|_| all.iter().all(|v| v[j] == all[0][j])))
        .collect()
}

/// The values an unknown bit can have.
fn may(t: Trit) -> Vec<bool> {
    t.map_or(vec![false, true], |v| vec![v])
}

/// The result of a node from the values of its operands, bit 0 first (11.4.8, 11.4.11, 12.5 and the
/// semantics page for an x that chooses).
fn result(op: &Op, args: &[Vec<Trit>]) -> Vec<Trit> {
    let two = |f: fn(Trit, Trit) -> Trit| -> Vec<Trit> {
        args[0]
            .iter()
            .zip(&args[1])
            .map(|(a, b)| f(*a, *b))
            .collect()
    };
    match op {
        Op::Const(b) => (b.bits().iter())
            .map(|b| match b {
                Bit4::Zero => Some(false),
                Bit4::One => Some(true),
                _ => None,
            })
            .collect(),
        Op::Not => args[0].iter().map(|a| a.map(|v| !v)).collect(),
        Op::And => two(|a, b| match (a, b) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), Some(true)) => Some(true),
            _ => None,
        }),
        Op::Xor => two(|a, b| Some(a? ^ b?)),
        Op::Concat => args.iter().rev().flatten().copied().collect(),
        Op::Slice { lo, width } => args[0][*lo as usize..(*lo + *width) as usize].to_vec(),
        Op::Mux { .. } => {
            let takes = |s: bool| args[if s { 1 } else { 2 }].clone();
            merge(&may(args[0][0]).into_iter().map(takes).collect::<Vec<_>>())
        }
        Op::Select { .. } => {
            // Two items with labels of one bit.
            let mut all = Vec::new();
            for s in may(args[0][0]) {
                for l0 in may(args[1][0]) {
                    for l1 in may(args[3][0]) {
                        let k = [s == l0, s == l1].iter().position(|m| *m);
                        all.push(args[k.map_or(5, |k| 2 * k + 2)].clone());
                    }
                }
            }
            merge(&all)
        }
        _ => unreachable!(),
    }
}

/// The value of every signal after `rounds` rounds over the nodes from the bits `start`.
fn settle(m: &Module, ins: &[(SigId, Vec<Trit>)], start: Trit, rounds: usize) -> Vec<Vec<Trit>> {
    let mut v: Vec<Vec<Trit>> = (m.sigs.iter())
        .map(|s| vec![start; s.width as usize])
        .collect();
    for (s, bits) in ins {
        v[s.index()].clone_from(bits);
    }
    for _ in 0..rounds {
        for n in &m.nodes {
            let args: Vec<Vec<Trit>> = n.args.iter().map(|a| v[a.index()].clone()).collect();
            v[n.out.index()] = result(&n.op, &args);
        }
    }
    v
}

/// Whether a bit reads itself when every bit of a choice reads all of the control.
fn reads_itself_through_a_control(m: &Module) -> bool {
    let mut first = vec![0usize];
    for s in &m.sigs {
        first.push(first[first.len() - 1] + s.width as usize);
    }
    let bits = first[m.sigs.len()];
    let mut reads = vec![vec![false; bits]; bits];
    for n in &m.nodes {
        let w = m.sigs[n.out.index()].width as usize;
        let mut at = n
            .args
            .iter()
            .map(|a| m.sigs[a.index()].width as usize)
            .sum();
        for (k, a) in n.args.iter().enumerate() {
            let (wa, a) = (m.sigs[a.index()].width as usize, first[a.index()]);
            at -= wa;
            for j in 0..w {
                let out = first[n.out.index()] + j;
                match n.op {
                    Op::Concat if (at..at + wa).contains(&j) => reads[out][a + j - at] = true,
                    Op::Concat => {}
                    Op::Slice { lo, .. } => reads[out][a + lo as usize + j] = true,
                    Op::Mux { .. } if k == 0 => reads[out][a] = true,
                    Op::Select { .. } if k == 0 || k == 1 || k == 3 => reads[out][a] = true,
                    _ => reads[out][a + j] = true,
                }
            }
        }
    }
    for k in 0..bits {
        let below = reads[k].clone();
        for row in reads.iter_mut().filter(|row| row[k]) {
            for (bit, more) in row.iter_mut().zip(&below) {
                *bit |= more;
            }
        }
    }
    (0..bits).any(|k| reads[k][k])
}

/// Every random model that passes the loop check has one value for each signal, and the encoding has it.
/// Some of the models pass only because a choice of one value does not read its control.
pub fn check_a_model_without_a_loop_has_one_value(rules: &Rules) -> Res {
    let (mut passed, mut needed, mut refused) = (0, 0, 0);
    for seed in 1..=6000u64 {
        let m = random_cycle(&mut Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15)));
        let all = model(vec![m.clone()]);
        if verify_under(&all, rules).is_err() {
            refused += 1;
            continue;
        }
        passed += 1;
        needed += usize::from(reads_itself_through_a_control(&m));
        let nets = clock_nets_with(&all, &ClockSpec::None, rules).map_err(|d| format!("{d:?}"))?;
        let mut ab = AigBuilder::new();
        let blasted = one_clock(&all, &nets, Encoding::Dual, rules, &mut ab)
            .map_err(|d| format!("seed {seed}: {d:?}"))?;
        let aig = ab.finish().map_err(|e| e.to_string())?;
        let bits: usize = m.sigs.iter().map(|s| s.width as usize).sum();
        for a in 0..16usize {
            let given: Vec<bool> = (0..4).map(|k| a >> k & 1 == 1).collect();
            let known = |r: std::ops::Range<usize>| given[r].iter().map(|b| Some(*b)).collect();
            let ins = [(m.ports[0].sig, known(0..3)), (m.ports[1].sig, known(3..4))];
            let want = settle(&m, &ins, Some(false), bits + 1);
            for start in [Some(true), None] {
                if settle(&m, &ins, start, bits + 1) != want {
                    return Err(format!(
                        "seed {seed}: the value depends on the start: {m:?}"
                    ));
                }
            }
            let ev = eval(
                &aig,
                &Trace {
                    init: Vec::new(),
                    steps: vec![given.clone()],
                },
            );
            for p in &m.ports {
                let got: Vec<Trit> = blasted.sigs[&p.sig]
                    .iter()
                    .map(|x| (!ev.value(0, x.x)).then(|| ev.value(0, x.v)))
                    .collect();
                if got != want[p.sig.index()] {
                    return Err(format!(
                        "seed {seed}, inputs {a:04b}: `{}` is {:?}, the encoding gives {got:?}: {m:?}",
                        p.name,
                        want[p.sig.index()]
                    ));
                }
            }
        }
    }
    if passed < 1000 || needed < 100 || refused < 1000 {
        return Err(format!(
            "{passed} passed, {needed} needed the rule, {refused} refused"
        ));
    }
    Ok(())
}
