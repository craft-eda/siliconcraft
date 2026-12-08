//! The bank of the `dar` cut sets (`DarBank`, the one generic bank of `cut_bank` over the 8 slots
//! of 4 leaves): the parallel fill equals the serial store, and after edits `refresh` makes exactly
//! the sets the edits made stale: a refreshed set is `compute_set` of the current sets of its fanins
//! and the current references, an untouched set is bit for bit what it was, no used cut names a dead
//! node, and the truth table of every cut is the function of the root over its leaves on the session
//! as it is. With the fault `dar_bank_not_refreshed` the checks fail.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use std::collections::BTreeMap;

use sc_bit::BitIr;
use sc_bit::flat::Serial;
use sc_kernel::run_at;
use sc_logic::cut_bank::CutSets;
use sc_logic::dar_cut::{Cuts, DarBank, SLOTS};
use sc_logic::net::Kind;
use sc_logic::prelude::*;
use sc_logic::{BitNet, Faults, LocalLit, Reader};

use super::apply::Rng;
use super::rewrite_session::net;
use super::rwr_bank::modules;

type Set = [sc_logic::dar_cut::Cut; SLOTS];

/// The modules of the tests: the parity inputs, and random modules with XOR rows, two regions and
/// roles.
fn bodies() -> Vec<(BitIr, sc_bit::BModuleId)> {
    let mut v = modules();
    for seed in 1..=4u64 {
        let n = net(seed * 7919, 10, 160, 8, true);
        v.push((n.ir, n.m));
    }
    v
}

fn live_gates<S: Storage>(s: &S) -> Vec<u32> {
    (0..s.num_ids()).filter(|&i| s.is_and(i)).collect()
}

fn sets_of(bank: &DarBank, ids: &[u32]) -> Vec<Option<Set>> {
    ids.iter().map(|&i| bank.get(i).copied()).collect()
}

/// A fill with no edit equals the serial store: the sets the walk of `dc2` makes at the visits.
#[test]
fn a_fill_with_no_edit_equals_the_serial_store() {
    let mut compared = 0;
    for (mut ir, m) in bodies() {
        let (net, _) = BitNet::open_scratch_with(&mut ir, m, &Serial, Faults::default()).unwrap();
        let bank = DarBank::fill(&net).unwrap();
        let serial = Cuts::serial_walk(&net);
        for id in live_gates(&net) {
            assert_eq!(
                bank.get(id).copied(),
                serial.get(id).copied(),
                "the set of node {id}"
            );
            compared += 1;
        }
    }
    assert!(compared > 100, "{compared} sets compared");
}

/// The fill is the same at 1, 8 and 16 threads.
#[test]
fn the_fill_is_the_same_at_1_8_and_16_threads() {
    for (mut ir, m) in bodies() {
        let (net, _) = BitNet::open_scratch_with(&mut ir, m, &Serial, Faults::default()).unwrap();
        let ids = live_gates(&net);
        let want = run_at(1, || sets_of(&DarBank::fill(&net).unwrap(), &ids)).unwrap();
        for t in [8, 16] {
            let got = run_at(t, || sets_of(&DarBank::fill(&net).unwrap(), &ids)).unwrap();
            assert_eq!(got, want, "{t} threads");
        }
    }
}

/// The value of node `n` under the input assignment of `seed`: an input takes a pseudo-random value
/// of its number and the seed; AND gates and XOR rows are computed from their operands.
fn value<S: Storage>(net: &S, n: u32, seed: u64, memo: &mut BTreeMap<u32, bool>) -> bool {
    if let Some(&v) = memo.get(&n) {
        return v;
    }
    let v = if n == 0 {
        false
    } else if let Some(g) = net.gate_of(n) {
        let [a, b] = g
            .fanins
            .map(|l| value(net, l.node(), seed, memo) ^ l.is_compl());
        if g.kind == Kind::Xor { a ^ b } else { a & b }
    } else {
        let h = (u64::from(n) ^ seed.wrapping_mul(0xD6E8_FEB8_6659_FD93))
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (h >> 33) & 1 == 1
    };
    memo.insert(n, v);
    v
}

/// Every check of the oracle on the sets of the live gates; the first failure. A cut is a function
/// of its leaves for the values the leaves can take together (a leaf may be a function of another:
/// the cuts of the `dar` package are right on those values only, as in the source), so the truth
/// table is read against the simulation of the root on random assignments of the inputs.
fn check_sets<S: Storage>(net: &S, bank: &DarBank) -> Result<(), String> {
    let gates = live_gates(net);
    for &id in &gates {
        let Some(set) = bank.get(id) else {
            return Err(format!("node {id} has no set"));
        };
        for c in set.iter().filter(|c| c.used) {
            if let Some(&dead) = c.leaves[..usize::from(c.n)]
                .iter()
                .find(|&&l| !net.is_live(l))
            {
                return Err(format!("the set of {id} names the dead node {dead}"));
            }
        }
    }
    for seed in 0..48u64 {
        // one table of values for every gate and every cut under this assignment
        let mut memo = BTreeMap::new();
        for &id in &gates {
            let want = value(net, id, seed, &mut memo);
            for c in bank.get(id).unwrap().iter().filter(|c| c.used) {
                let leaves = &c.leaves[..usize::from(c.n)];
                let m = leaves.iter().enumerate().fold(0usize, |m, (i, &l)| {
                    m | (usize::from(value(net, l, seed, &mut memo)) << i)
                });
                if ((c.truth >> m) & 1 == 1) != want {
                    return Err(format!(
                        "the truth table {:#06x} of a cut of {id} over {leaves:?} says {} at {m:#x}, simulation {want}",
                        c.truth,
                        (c.truth >> m) & 1
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Edits one root at a time, as a host does a wave of one root, and checks the refreshed bank after
/// each edit. The number of refreshed sets, or the first failure.
fn run_edits(faults: Faults) -> Result<usize, String> {
    let (mut edits, mut redone_total, mut pruned) = (0, 0, 0);
    for (k, (mut ir, m)) in bodies().into_iter().enumerate() {
        let (mut net, _) = BitNet::open_scratch_with(&mut ir, m, &Serial, faults).unwrap();
        net.start_reverse_levels();
        let mut bank = DarBank::fill(&net).unwrap();
        check_sets(&net, &bank)?;
        let mut rng = Rng(0x5EED ^ ((k as u64 + 1) * 977));
        for _ in 0..30 {
            let gates: Vec<u32> = live_gates(&net)
                .into_iter()
                .filter(|&g| !net.fanouts(g).is_empty())
                .collect();
            if gates.is_empty() {
                break;
            }
            let g = gates[rng.below(gates.len())];
            // a node below `g` cannot read it: no loop
            let below: Vec<u32> = (0..net.num_ids())
                .filter(|&n| net.is_live(n) && n != g && net.level(n) < net.level(g))
                .collect();
            let new = if below.is_empty() || rng.below(8) == 0 {
                LocalLit::FALSE.not_if(rng.below(2) == 1)
            } else {
                LocalLit::new(below[rng.below(below.len())], rng.below(2) == 1)
            };
            let readers: Vec<u32> = net
                .fanouts(g)
                .iter()
                .filter_map(|r| match r {
                    Reader::Gate(x) => Some(x),
                    Reader::Out(_) => None,
                })
                .collect();
            let ids = live_gates(&net);
            let before = sets_of(&bank, &ids);
            let mark = net.body().touched_mark();
            let n_before = net.num_ids();
            net.replace(g, new, true);
            edits += 1;
            let gone = net.take_unhashed();
            let mut frontier = readers;
            frontier.extend(net.body().touched_since(mark));
            frontier.extend(n_before..net.num_ids());
            let redone = bank.refresh(&net, &gone, &frontier);
            redone_total += redone.len();
            // the refresh stays inside the closure of the frontier and the gone nodes: the live
            // gates among them, the rows the edit made and, from them upward, every reader
            let mut closure: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
            let mut stack: Vec<u32> = frontier.iter().chain(&gone).copied().collect();
            while let Some(n) = stack.pop() {
                // a row that is no gate seeds only when the edit made it or took it out of the table
                // (its set is forgotten): the refresh gives a row that keeps its set no new set
                if !net.is_live(n) || (!net.is_and(n) && n < n_before && !gone.contains(&n)) {
                    continue;
                }
                if net.is_and(n) && !closure.insert(n) {
                    continue;
                }
                for r in net.fanouts(n) {
                    if let Reader::Gate(x) = r
                        && net.is_and(x)
                        && !closure.contains(&x)
                    {
                        stack.push(x);
                    }
                }
            }
            if let Some(&out) = redone.iter().find(|n| !closure.contains(n)) {
                return Err(format!(
                    "the refresh remade {out}, outside the closure of the edit"
                ));
            }
            pruned += usize::from(redone.len() < closure.len());
            // a refreshed set is `compute_set` of the current sets and references
            for &n in &redone {
                let want = bank.sets().compute_set(&net, n);
                if want.as_deref() != bank.get(n) {
                    return Err(format!("the refreshed set of {n} is not compute_set"));
                }
            }
            // an untouched set is bit for bit what it was
            let keep: BTreeMap<u32, Option<Set>> = ids.into_iter().zip(before).collect();
            for (&n, old) in &keep {
                if net.is_and(n) && !redone.contains(&n) && old.as_ref() != bank.get(n) {
                    return Err(format!("the untouched set of {n} changed"));
                }
            }
            check_sets(&net, &bank)?;
        }
    }
    assert!(edits > 0, "no edit: the test would pass on nothing");
    // some refresh stops below the closure: a set that did not change does not remake its readers
    if !faults.dar_bank_not_refreshed && pruned == 0 {
        return Err("the refresh remade the whole closure of every edit".into());
    }
    Ok(redone_total)
}

#[test]
fn after_edits_the_refreshed_sets_are_the_oracle_and_the_untouched_ones_are_unchanged() {
    let redone = run_edits(Faults::default()).unwrap();
    assert!(
        redone > 0,
        "no set was refreshed: the test would pass on nothing"
    );
}

/// Without the refresh the oracle fails: a set names a dead node, a made gate has no set, or a
/// truth table is that of the body before the edit.
#[test]
fn the_fault_dar_bank_not_refreshed_fails_the_oracle() {
    let f = Faults {
        dar_bank_not_refreshed: true,
        ..Faults::default()
    };
    let err = run_edits(f).unwrap_err();
    assert!(
        err.contains("dead node") || err.contains("has no set") || err.contains("truth table"),
        "{err}"
    );
}
