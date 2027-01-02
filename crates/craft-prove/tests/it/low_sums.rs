//! Words of which the second side has the high bits only.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x, y name literals"
)]

use craft_kernel::{Job, map_range};
use craft_prove::{
    Cone, Goal, Lit, MEMBER_TRIES, Outcome, ProveOpts, SharedOpts, Task, Verdict, add_low_sums,
    prove_shared,
};
use craft_sat::Budget;

use crate::gen_cones::Rng;
use crate::gen_words::{Arch, Fault, Shape, arch, mul_add, mul_sub, rare_value};
use crate::steps::check_on;

fn run(cone: &Cone, goals: &[Goal]) -> Outcome {
    let opts = ProveOpts {
        sim_words: 16,
        budget: Budget::conflicts(1000),
        escalation: 100_000,
        members: MEMBER_TRIES,
        local: true,
        seed: 1,
    };
    let task = Task {
        cone,
        goals,
        hints: &[],
        opts: &opts,
        stop_at_open: false,
        words: &[],
    };
    prove_shared(&task, &SharedOpts::default(), &Job::default()).unwrap()
}

fn proved(out: &Outcome) -> usize {
    let is = |v: &&Verdict| matches!(v, Verdict::Proved { .. });
    out.verdicts.iter().filter(is).count()
}

/// The values of each node under 512 assignments: random ones, the first that of [`rare_value`].
fn values(c: &Cone) -> Vec<Vec<bool>> {
    let mut r = Rng(11);
    let mut v: Vec<Vec<bool>> = vec![vec![false; 512]; c.len()];
    for n in 1..c.len() {
        let k = u32::try_from(n).unwrap();
        v[n] = if let Some(i) = c.leaf_of(k) {
            let x = (0..512).map(|a| {
                if a == 0 {
                    rare_value(i as usize)
                } else {
                    r.flip()
                }
            });
            x.collect()
        } else {
            let of = c.fanins(k).map(|l| (l.node() as usize, l.is_compl()));
            let at = |j: usize, a: usize| v[of[j].0][a] ^ of[j].1;
            let xor = c.is_xor(k);
            let gate = |a| {
                if xor {
                    at(0, a) ^ at(1, a)
                } else {
                    at(0, a) & at(1, a)
                }
            };
            (0..512).map(gate).collect()
        };
    }
    v
}

const SHAPE: Shape = Shape {
    n: 14,
    w: 18,
    c: 18,
    signed: false,
};

/// The bits of the second side that are not there.
const LOW: usize = 10;

/// `a * b + c`, or `a * b - c`, with goals for the high bits alone. Gives the low bits of the first side.
fn high_bits(minus: bool, other: Arch, fault: Fault) -> (Cone, Vec<Goal>, Vec<Lit>) {
    let leaves = u32::try_from(2 * SHAPE.n + SHAPE.c).unwrap();
    let mut cone = Cone::new(leaves, 0);
    let x: Vec<Lit> = (0..leaves).map(|i| cone.leaf(i).unwrap()).collect();
    let word = |cone: &mut Cone, arch, fault| {
        if minus {
            mul_sub(cone, &x, SHAPE, arch)
        } else {
            mul_add(cone, &x, SHAPE, arch, fault).0
        }
    };
    let a = word(&mut cone, arch("adbnf"), Fault::None);
    cone.second_side();
    let b = word(&mut cone, other, fault);
    let goals = a.iter().zip(&b).skip(LOW);
    let goals = goals.map(|(&a, &b)| Goal::Equal(a, b)).collect();
    (cone, goals, a[..LOW].to_vec())
}

/// The other bits are written as gates, and then every goal is proved. Without them none above the first
/// ones is.
#[test]
fn a_word_without_its_low_bits_is_proved_with_new_gates() {
    let cases = [
        (false, "awkof"),
        (false, "aabnf"),
        (false, "aasof"),
        (true, "awrnf"),
        (true, "awknf"),
        (true, "aasof"),
    ];
    let few = map_range(cases.len(), |i| {
        let (minus, other) = cases[i];
        let (mut cone, goals, low) = high_bits(minus, arch(other), Fault::None);
        let before = cone.len();
        let new = add_low_sums(&mut cone, &goals, &low, 1, &Job::default()).unwrap();
        // One goal for each bit and one for the carry.
        assert_eq!(new.len(), LOW + 1, "{minus} {other}");
        assert!(cone.len() > before);
        let all = [&goals[..], &new].concat();
        let out = run(&cone, &all);
        check_on(&cone, &all, &out, &values(&cone));
        assert_eq!(proved(&out), all.len(), "{minus} {other}");
        proved(&run(&cone, &goals)) < goals.len()
    });
    assert_eq!(few, [true; 6]);
}

/// An error in the second side, in a counter or in a cell of the last adder, some of them under one of
/// 2^46 assignments: the goals that it changes are not proved.
#[test]
fn an_error_below_the_high_bits_is_not_proved() {
    let faults: Vec<Fault> = (1..40)
        .step_by(8)
        .flat_map(|k| {
            [
                Fault::LostCarry(k),
                Fault::RareCarry(k),
                Fault::RareProduct(k),
                Fault::RarePrefix(k),
            ]
        })
        .collect();
    let wrong = map_range(faults.len(), |i| {
        let (mut cone, goals, low) = high_bits(false, arch("awkof"), faults[i]);
        let new = add_low_sums(&mut cone, &goals, &low, 1, &Job::default()).unwrap();
        let all = [&goals[..], &new].concat();
        let out = run(&cone, &all);
        let v = values(&cone);
        check_on(&cone, &all, &out, &v);
        let differs = |g: &Goal| {
            let [a, b] = g.lits();
            let at = |l: Lit, k: usize| v[l.node() as usize][k] ^ l.is_compl();
            (0..512).any(|k| at(a, k) != at(b, k))
        };
        let wrong: Vec<bool> = goals.iter().map(differs).collect();
        for (v, wrong) in out.verdicts.iter().zip(&wrong) {
            assert!(
                !wrong || !matches!(v, Verdict::Proved { .. }),
                "{:?}",
                faults[i]
            );
        }
        wrong.contains(&true)
    });
    let wrong = wrong.iter().filter(|w| **w).count();
    assert!(wrong * 2 > faults.len(), "{wrong} of {}", faults.len());
}
