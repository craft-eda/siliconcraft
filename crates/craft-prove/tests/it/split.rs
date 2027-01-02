//! Tests of the split of a goal by its products: a wide OR that one side has in another grouping.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x, y name literals"
)]

use craft_kernel::{Job, run_at};
use craft_prove::{
    Cone, Goal, Lit, MEMBER_TRIES, Outcome, ProveOpts, SharedOpts, Task, Verdict, prove,
    prove_shared,
};
use craft_sat::{BatSolver, Budget};

use crate::copies::{own, sampled, units};
use crate::gen_cones::Rng;
use crate::steps::check_on;

/// A queue: its entries, the bits of a number and those of an address.
#[derive(Clone, Copy)]
struct Queue {
    entries: usize,
    id: usize,
    address: usize,
}

const QUEUE: Queue = Queue {
    entries: 4,
    id: 4,
    address: 8,
};

/// An error of the second side in the logic of one entry for the first request.
#[derive(Clone, Copy, PartialEq)]
enum Wrong {
    None,
    /// One address is compared without one of its bits.
    Address(usize),
    /// The number can be equal too.
    Older(usize),
}

fn and(c: &mut Cone, of: &[Lit]) -> Lit {
    let (first, rest) = of.split_first().unwrap();
    rest.iter().fold(*first, |a, b| c.and(a, *b).unwrap())
}

fn or(c: &mut Cone, of: &[Lit]) -> Lit {
    let not: Vec<Lit> = of.iter().map(|l| !*l).collect();
    !and(c, &not)
}

/// The bits of an entry or of a request: whether an entry is valid, the number, and the address or two of them.
struct Leaves<'a> {
    valid: Lit,
    id: &'a [Lit],
    address: &'a [Lit],
}

/// Whether an entry is valid, has a larger number than the request, and one of the two addresses of the request.
fn hit(c: &mut Cone, e: &Leaves<'_>, request: &Leaves<'_>) -> Lit {
    // The first bit from the top that differs decides.
    let (mut larger, mut same) = (Vec::new(), Lit::TRUE);
    for (a, b) in e.id.iter().zip(request.id).rev() {
        larger.push(and(c, &[same, *a, !*b]));
        let differ = c.xor(*a, *b).unwrap();
        same = c.and(same, !differ).unwrap();
    }
    let larger = or(c, &larger);
    let mut found = Vec::new();
    for address in request.address.chunks(e.address.len()) {
        let bits = e.address.iter().zip(address);
        let equal: Vec<Lit> = bits.map(|(a, b)| !c.xor(*a, *b).unwrap()).collect();
        found.push(and(c, &equal));
    }
    let found = or(c, &found);
    and(c, &[e.valid, larger, found])
}

/// [`hit`] as a netlist can have it, as two products of two factors: the number from the other end, and an address as
/// one-sided differences, half of them in each factor.
fn factors(c: &mut Cone, e: &Leaves<'_>, request: &Leaves<'_>, wrong: [bool; 2]) -> [[Lit; 2]; 2] {
    let mut larger = Lit::FALSE.flip(wrong[1]);
    for (a, b) in e.id.iter().zip(request.id) {
        // `a & !b`, or not `!a & b` and larger so far.
        let (up, down) = (and(c, &[*a, !*b]), and(c, &[!*a, *b]));
        let keeps = and(c, &[!down, larger]);
        larger = or(c, &[up, keeps]);
    }
    let width = e.address.len();
    [0, 1].map(|r| {
        let address = &request.address[r * width..][..width];
        let mut differ = [Vec::new(), Vec::new()];
        for (i, (a, b)) in e.address.iter().zip(address).enumerate() {
            if wrong[0] && (r, i) == (1, 1) {
                continue;
            }
            differ[i % 2].push(and(c, &[*a, !*b]));
            differ[(i + 1) % 2].push(and(c, &[!*a, *b]));
        }
        let [p, s] = differ.map(|d| !or(c, &d));
        [and(c, &[larger, p]), and(c, &[e.valid, s])]
    })
}

/// Whether an entry of the queue is a [`hit`], for each of `requests` requests: an OR over the entries. The first side
/// has it as it is written. The second one takes four products of different entries together,
/// `p1 q1 | p2 q2 | p3 q3 | p4 q4`, as the AND of the 16 ORs with one factor of each. Every other goal is about the
/// complements.
fn queue(q: Queue, wrong: Wrong, requests: usize) -> (Cone, Vec<Goal>) {
    let (entry, request) = (1 + q.id + q.address, q.id + 2 * q.address);
    let leaves = u32::try_from(q.entries * entry + requests * request).unwrap();
    let mut c = Cone::new(leaves, 0);
    let x: Vec<Lit> = (0..leaves).map(|k| c.leaf(k).unwrap()).collect();
    let (entries, asked) = x.split_at(q.entries * entry);
    let entries: Vec<Leaves<'_>> = { entries.chunks(entry) }
        .map(|e| Leaves {
            valid: e[0],
            id: &e[1..=q.id],
            address: &e[1 + q.id..],
        })
        .collect();
    let asked: Vec<Leaves<'_>> = { asked.chunks(request) }
        .map(|r| Leaves {
            valid: Lit::TRUE,
            id: &r[..q.id],
            address: &r[q.id..],
        })
        .collect();
    let mut first = Vec::new();
    for r in &asked {
        let hits: Vec<Lit> = entries.iter().map(|e| hit(&mut c, e, r)).collect();
        first.push(or(&mut c, &hits));
    }
    c.second_side();
    let mut goals = Vec::new();
    for (k, r) in asked.iter().enumerate() {
        let mut products = Vec::new();
        for (i, e) in entries.iter().enumerate() {
            let wrong = [Wrong::Address(i), Wrong::Older(i)].map(|w| k == 0 && w == wrong);
            products.extend(factors(&mut c, e, r, wrong));
        }
        // The first with the last, and so on: no group is about the entries of one part of the first OR.
        let half = products.len() / 2;
        let mixed: Vec<[Lit; 2]> = (0..half)
            .flat_map(|k| [products[k], products[2 * half - 1 - k]])
            .collect();
        let mut groups = Vec::new();
        for of in mixed.chunks(4) {
            let sums: Vec<Lit> = (0..1usize << of.len())
                .map(|row| {
                    let one = of.iter().enumerate().map(|(i, f)| f[row >> i & 1]);
                    let one: Vec<Lit> = one.collect();
                    or(&mut c, &one)
                })
                .collect();
            groups.push(and(&mut c, &sums));
        }
        let second = or(&mut c, &groups);
        let inverted = k % 2 == 1;
        goals.push(Goal::Equal(first[k].flip(inverted), second.flip(inverted)));
    }
    (c, goals)
}

/// The calls get 100 conflicts, and the search as many as `goals` goals can use that way, a part of them for the pairs
/// near the top of each OR.
fn opts(goals: u64) -> ProveOpts {
    ProveOpts {
        sim_words: 4,
        budget: Budget::conflicts(100),
        escalation: goals * 6 * 64 * 100,
        members: MEMBER_TRIES,
        local: true,
        seed: 1,
    }
}

fn task<'a>(cone: &'a Cone, goals: &'a [Goal], opts: &'a ProveOpts) -> Task<'a> {
    Task {
        cone,
        goals,
        hints: &[],
        opts,
        stop_at_open: false,
        words: &[],
    }
}

fn shared(cone: &Cone, goals: &[Goal], opts: &ProveOpts) -> Outcome {
    let t = task(cone, goals, opts);
    prove_shared(&t, &SharedOpts::default(), &Job::default()).unwrap()
}

/// The values of each node under assignments in which a request often has the address of an entry.
fn values(q: Queue, c: &Cone) -> Vec<Vec<bool>> {
    const ROWS: usize = 512;
    let mut r = Rng(7);
    let entry = 1 + q.id + q.address;
    let leaves = c.leaves() as usize;
    let rows: Vec<Vec<bool>> = (0..ROWS)
        .map(|_| {
            let mut row: Vec<bool> = (0..leaves).map(|_| r.flip()).collect();
            let from = r.below(q.entries) * entry + 1 + q.id;
            for request in (q.entries * entry..leaves).step_by(q.id + 2 * q.address) {
                let to = request + q.id + r.below(2) * q.address;
                row.copy_within(from..from + q.address, to);
                if r.flip() {
                    row[to + r.below(q.address)] ^= true;
                }
            }
            row
        })
        .collect();
    let mut v: Vec<Vec<bool>> = Vec::with_capacity(c.len());
    v.push(vec![false; ROWS]);
    for n in 1..u32::try_from(c.len()).unwrap() {
        let of = |l: Lit, k: usize| v[l.node() as usize][k] ^ l.is_compl();
        let value = |k: usize| {
            if let Some(i) = c.leaf_of(n) {
                return rows[k][i as usize];
            }
            let [a, b] = c.fanins(n).map(|l| of(l, k));
            if c.is_xor(n) { a ^ b } else { a & b }
        };
        let row = (0..ROWS).map(value).collect();
        v.push(row);
    }
    v
}

/// The search on one solver, which has no split, leaves the goal open with the same conflicts.
#[test]
fn a_wide_or_in_another_grouping_is_proved_by_its_products() {
    let (c, goals) = queue(QUEUE, Wrong::None, 1);
    let opts = opts(1);
    let without = prove(
        &task(&c, &goals, &opts),
        &mut BatSolver::new(),
        &Job::default(),
    );
    assert!(without.unwrap().verdicts[0].is_open());
    let out = shared(&c, &goals, &opts);
    assert!(matches!(out.verdicts[0], Verdict::Proved { .. }));
    assert_ne!(out.proof.gates.len(), 0);
    check_on(&c, &goals, &out, &values(QUEUE, &c));
}

/// Each of three equal queues has the gates of its own products in the proof, for the calls of one.
#[test]
fn equal_goals_share_the_search_for_their_products() {
    let base = queue(QUEUE, Wrong::None, 1);
    let one = shared(&base.0, &base.1, &opts(1));
    let n = base.0.leaves();
    let (c, goals) = units(&base, 3 * n, (0..3).map(|k| own(k, n)).collect());
    let out = shared(&c, &goals, &opts(1));
    assert!(
        out.verdicts
            .iter()
            .all(|v| matches!(v, Verdict::Proved { .. }))
    );
    assert_eq!(out.stats.conflicts, one.stats.conflicts);
    assert_eq!(out.proof.gates.len(), 3 * one.proof.gates.len());
    check_on(&c, &goals, &out, &sampled(&c));
}

/// An error in one product is an assignment among very many. The goal with it is never proved, and the one beside it is.
#[test]
fn a_goal_with_a_product_that_only_one_side_has_is_not_proved() {
    for wrong in [Wrong::Address(2), Wrong::Older(1), Wrong::Address(3)] {
        let (c, goals) = queue(QUEUE, wrong, 2);
        let out = shared(&c, &goals, &opts(2));
        assert!(!matches!(out.verdicts[0], Verdict::Proved { .. }));
        assert!(matches!(out.verdicts[1], Verdict::Proved { .. }));
        check_on(&c, &goals, &out, &values(QUEUE, &c));
    }
}

/// With more entries the products do not fit in the conflicts of one goal.
#[test]
fn an_unfinished_split_leaves_no_step() {
    let q = Queue {
        entries: 8,
        id: 6,
        address: 12,
    };
    let (c, goals) = queue(q, Wrong::None, 1);
    let out = shared(&c, &goals, &opts(1));
    assert!(out.verdicts[0].is_open());
    assert_eq!(out.proof.gates.len(), 0);
    check_on(&c, &goals, &out, &values(q, &c));
}

#[test]
fn the_split_is_the_same_at_any_thread_count() {
    let (c, goals) = queue(QUEUE, Wrong::Older(0), 5);
    let opts = opts(5);
    let one = run_at(1, || shared(&c, &goals, &opts)).unwrap();
    assert_ne!(one.proof.gates.len(), 0);
    for threads in [2, 8] {
        let many = run_at(threads, || shared(&c, &goals, &opts)).unwrap();
        assert_eq!(one, many, "{threads} threads");
    }
}
