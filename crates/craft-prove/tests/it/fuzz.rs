//! Generated cones, small enough to know every answer, under budgets that run out, tiny tasks and
//! errors that one assignment shows: every verdict and every step is checked against all
//! assignments.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x, y name literals"
)]

use craft_kernel::{Job, map_range, run_at};
use craft_prove::{
    Carries, Cone, Goal, Hint, Lit, Outcome, ProveOpts, SharedOpts, Task, Verdict, prove,
    prove_shared,
};
use craft_sat::{BatSolver, Budget};

use crate::gen_cones::{Rng, rewritten};
use crate::gen_words::{Arch, Fault, Final, Rows, Shape, Tree, pair};
use crate::steps::check;

/// The seeds: a fixed set, so a failure repeats.
const CASES: usize = 1500;

struct Case {
    cone: Cone,
    goals: Vec<Goal>,
    hints: Vec<Hint>,
}

/// An error in a gate of the second side.
#[derive(Clone, Copy)]
enum Wrong {
    /// An operand is complemented.
    Operand,
    /// The value is wrong under one assignment of the leaves.
    Minterm,
}

/// `a & b` or `a ^ b` in a rewritten form, or through gates that read a constant.
fn form(c: &mut Cone, r: &mut Rng, xor: bool, a: Lit, b: Lit) -> Lit {
    if r.below(5) == 0 {
        let p = c.and(a, Lit::TRUE).unwrap();
        let q = c.xor(b, Lit::TRUE).unwrap();
        return if xor { c.xor(p, !q) } else { c.and(p, !q) }.unwrap();
    }
    rewritten(c, r, xor, a, b)
}

/// `q ^ (s & r)`, as it stands or as a multiplexer of `q ^ r` and `q`.
fn conditional(c: &mut Cone, r: &mut Rng, [s, x, q]: [Lit; 3]) -> Lit {
    if r.flip() {
        let p = c.and(s, x).unwrap();
        return c.xor(q, p).unwrap();
    }
    let p = c.xor(x, q).unwrap();
    let (on, off) = (c.and(p, s).unwrap(), c.and(!s, q).unwrap());
    !c.and(!on, !off).unwrap()
}

/// Random logic on the first side, some of it in a rewritten form, and a copy on the second with
/// up to three errors. The goals and the hints are true and false ones, of both kinds and with
/// complements, about any gates.
fn case(r: &mut Rng) -> Case {
    let (leaves, gates) = (2 + r.below(7), 3 + r.below(60));
    let mut c = Cone::new(u32::try_from(leaves).unwrap(), 0);
    let mut x = vec![Lit::FALSE];
    x.extend((0..leaves).map(|i| c.leaf(u32::try_from(i).unwrap()).unwrap()));
    let (span, xors) = (2 + r.below(12), 1 + r.below(5));
    let mut a = x.clone();
    let mut ops = Vec::new();
    for _ in 0..gates {
        let mut pick = |n: usize| {
            let l = if r.below(3) == 0 {
                r.below(n)
            } else {
                n - 1 - r.below(n.min(span))
            };
            (l, r.flip())
        };
        let (p, q, s) = (pick(a.len()), pick(a.len()), pick(a.len()));
        let xor = r.below(xors) == 0;
        let by = (r.below(4) == 0).then_some(s);
        let (l, m) = (a[p.0].flip(p.1), a[q.0].flip(q.1));
        a.push(if let Some(s) = by {
            conditional(&mut c, r, [a[s.0].flip(s.1), l, m])
        } else if r.below(4) == 0 {
            form(&mut c, r, xor, l, m)
        } else if xor {
            c.xor(l, m).unwrap()
        } else {
            c.and(l, m).unwrap()
        });
        ops.push((xor, p, q, by));
    }
    c.second_side();
    let mut wrong = vec![None; gates];
    for _ in 0..r.below(4) {
        let how = [Wrong::Operand, Wrong::Minterm][r.below(2)];
        wrong[r.below(gates)] = Some(how);
    }
    let mut b = x.clone();
    for (&(xor, p, q, by), wrong) in ops.iter().zip(wrong) {
        let operand = matches!(wrong, Some(Wrong::Operand));
        let (p, q) = (b[p.0].flip(p.1), b[q.0].flip(q.1 ^ operand));
        let mut l = match by {
            Some(s) => conditional(&mut c, r, [b[s.0].flip(s.1), p, q]),
            None => form(&mut c, r, xor, p, q),
        };
        if let Some(Wrong::Minterm) = wrong {
            let all = x[1..].iter().fold(Lit::TRUE, |m, y| {
                let y = y.flip(r.flip());
                c.and(m, y).unwrap()
            });
            l = c.xor(l, all).unwrap();
        }
        b.push(l);
    }
    let (goals, hints) = questions(&mut c, r, &a, &b);
    Case {
        cone: c,
        goals,
        hints,
    }
}

/// Goals and hints about the gates `a` of the first side and their copies `b`.
fn questions(c: &mut Cone, r: &mut Rng, a: &[Lit], b: &[Lit]) -> (Vec<Goal>, Vec<Hint>) {
    let (mut goals, mut hints) = (Vec::new(), Vec::new());
    for (&p, &q) in a.iter().zip(b).rev() {
        let f = r.flip();
        let other = b[r.below(b.len())].flip(r.flip());
        match r.below(12) {
            0..=4 => goals.push(Goal::Equal(p.flip(f), q.flip(f))),
            5 => goals.push(Goal::Equal(p.flip(f), other)),
            6 => goals.push(Goal::Equal(Lit::FALSE.flip(f), q)),
            7 => goals.push(Goal::BothZero(p.flip(f), other)),
            // Both are 0 when the copy is right.
            8 => goals.push(Goal::BothZero(c.and(p, !q).unwrap(), c.and(!p, q).unwrap())),
            _ => {}
        }
        match r.below(5) {
            0 | 1 => hints.push(Hint {
                a: p.flip(f),
                b: q.flip(f),
            }),
            2 => hints.push(Hint { a: p, b: other }),
            _ => {}
        }
    }
    (goals, hints)
}

/// A small sum of products in two architectures, right or with one error.
fn sum_of_products(r: &mut Rng) -> Case {
    let n = 2 + r.below(4);
    let shape = Shape {
        n,
        w: 2 + r.below(2 * n + 2),
        c: r.below(11 - 2 * n),
        signed: r.flip(),
    };
    let mut arch = || Arch {
        rows: [Rows::And, Rows::Booth][r.below(2)],
        tree: [Tree::Dadda, Tree::Wallace, Tree::Array][r.below(3)],
        last: [
            Final::Ripple,
            Final::BrentKung,
            Final::KoggeStone,
            Final::Sklansky,
        ][r.below(4)],
        minterms: r.flip(),
        fused: r.flip(),
    };
    let archs = [arch(), arch()];
    let k = 1 + r.below(30);
    let fault = match r.below(14) {
        0 => Fault::Product(k),
        1 => Fault::Flip(k),
        2 => Fault::LostCarry(k),
        3 => Fault::Prefix(k),
        4 => Fault::RareProduct(k),
        5 => Fault::RareCarry(k),
        6 => Fault::RarePrefix(k),
        _ => Fault::None,
    };
    let (cone, mut goals, _) = pair(shape, archs, fault);
    for g in &mut goals {
        let (Goal::Equal(a, b) | Goal::BothZero(a, b)) = *g;
        let flip = r.flip();
        *g = Goal::Equal(a.flip(flip), b.flip(flip));
    }
    Case {
        cone,
        goals,
        hints: Vec::new(),
    }
}

pub(crate) fn configs(r: &mut Rng) -> (ProveOpts, SharedOpts) {
    let opts = ProveOpts {
        sim_words: 1,
        budget: Budget::conflicts([0, 1, 2, 3, 5, 1000][r.below(6)]),
        escalation: [0, 3, 50, 500, 1_000_000][r.below(5)],
        members: [1, 2, 4][r.below(3)],
        local: r.flip(),
        seed: r.below(1 << 20) as u64,
    };
    let shared = SharedOpts {
        pairs: [1, 1, 2, 4, 64][r.below(5)],
        conflicts: [0, 1, 5, 20_000][r.below(4)],
        carries: if r.flip() {
            [Carries::All, Carries::Read][(opts.seed / 16 % 2) as usize]
        } else {
            Carries::None
        },
        refuted: [0, 50, u64::MAX][r.below(3)],
        copied: r.flip(),
        // From the seed and not a draw: a call has 1024 times the first budget at most, so with a budget of
        // 1 other draws have a goal that no allowance decides.
        small: [0, 2, 20, 256][(opts.seed % 4) as usize],
        alone: [0, 0, 1, 5][(opts.seed / 4 % 4) as usize],
    };
    (opts, shared)
}

/// Runs `answer` on every case under three configurations, and wants the three kinds of verdicts
/// often and some proofs by parities, and no open goal
/// with a large allowance.
fn every_case(words: bool, answer: impl Fn(&Task<'_>, &SharedOpts) -> Outcome + Sync) {
    let all = map_range(CASES, |seed| {
        let mut r = Rng(seed as u64);
        let case = if seed % 4 == 0 {
            sum_of_products(&mut r)
        } else {
            case(&mut r)
        };
        // Some goals as words, though most are none.
        let word = |k: usize| u32::try_from(k / (3 + seed % 3)).unwrap();
        let words: Vec<u32> = (0..case.goals.len()).map(word).collect();
        let mut sum = [0usize; 6];
        for _ in 0..3 {
            let (opts, shared) = configs(&mut r);
            let task = Task {
                cone: &case.cone,
                goals: &case.goals,
                hints: if r.below(3) == 0 { &case.hints } else { &[] },
                opts: &opts,
                stop_at_open: r.below(8) == 0,
                words: &words,
            };
            let out = answer(&task, &shared);
            check(&case.cone, &case.goals, &out);
            let open = out.verdicts.iter().any(Verdict::is_open);
            let is_refuted = |v: &Verdict| matches!(v, Verdict::Refuted(_));
            let is_short = shared.refuted < u64::MAX && out.verdicts.iter().any(is_refuted);
            let ample = opts.escalation == 1_000_000 && !task.stop_at_open && !is_short;
            assert!(!ample || !open, "seed {seed}: {opts:?} {shared:?}");
            sum[3] += out.proof.parities.len();
            sum[4] += out.proof.words.len();
            sum[5] += out.stats.words_alone as usize;
            for v in &out.verdicts {
                sum[match v {
                    Verdict::Proved { .. } => 0,
                    Verdict::Refuted(_) => 1,
                    Verdict::Open(_) => 2,
                }] += 1;
            }
        }
        sum
    });
    let sum = [0, 1, 2, 3, 4, 5].map(|k| all.iter().map(|n| n[k]).sum::<usize>());
    let enough = sum[0] > 15 * CASES && sum[1] > 5 * CASES && sum[2] > CASES / 4;
    assert!(
        enough && sum[3] > CASES / 8,
        "proved, refuted, open, parities, words, words alone: {sum:?}"
    );
    assert!(!words || sum[4] > CASES / 8, "{sum:?}");

    assert!(!words || sum[5] > CASES / 8, "{sum:?}");
}

#[test]
fn the_sweep_is_right_under_any_budget() {
    every_case(false, |t, _| {
        prove(t, &mut BatSolver::new(), &Job::default()).unwrap()
    });
}

#[test]
fn the_shared_sweep_is_right_and_the_same_under_any_budget() {
    every_case(true, |t, shared| {
        let at = |threads| {
            let job = Job::default();
            // A worker that waits for another pool runs more cases on the same stack, without a bound. A
            // thread of its own in between makes it only wait.
            let run = || run_at(threads, || prove_shared(t, shared, &job).unwrap()).unwrap();
            #[allow(clippy::disallowed_methods, reason = "one thread, joined at once")]
            let out = std::thread::scope(|s| s.spawn(run).join().unwrap());
            (out, job.progress().done)
        };
        let one = at(1);
        assert!(one == at(4), "{:?} {shared:?}", t.opts);
        one.0
    });
}
