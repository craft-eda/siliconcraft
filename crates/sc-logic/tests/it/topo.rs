//! The `topo` flag of a network and the reverse levels of a network whose ids are not in
//! topological order: the reverse levels of the reverse DFS of ABC equal those of the ordered
//! network, the flag follows the edits, and the passes agree after a renumber.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test, and the test networks are small"
)]

use sc_logic::inc::IncAig;
use sc_logic::prelude::*;
use sc_logic::refactor::{RefactorParams, refactor_net};
use sc_logic::resub::{ResubParams, resub_net};
use sc_logic::rwr::{RewriteParams, from_inc, rewrite_net, to_inc};
use sc_logic::{LocalLit, from_aig, parity};

use super::network::observe;

fn inputs() -> Vec<(String, sc_aiger::Aig)> {
    let mut v = parity::raw_inputs();
    v.extend(parity::refactor_inputs());
    v.extend(parity::rewrite_inputs());
    v
}

/// `new_of` that reverses the order of the gates and keeps the constant and the inputs.
fn reversed(inc: &IncAig) -> Vec<u32> {
    let first = 1 + inc.num_inputs();
    let n = inc.num_ids();
    (0..n)
        .map(|i| if i < first { i } else { first + (n - 1 - i) })
        .collect()
}

/// Whether some gate reads a gate: only then does reversing the rows break the order.
fn has_chain(inc: &IncAig) -> bool {
    (0..inc.num_ids()).any(|i| {
        inc.gate_of(i)
            .is_some_and(|g| g.fanins.iter().any(|l| inc.is_and(l.node())))
    })
}

fn network(aig: &sc_aiger::Aig) -> Option<IncAig> {
    let inc = to_inc(&from_aig(aig).ok()?).ok()?;
    has_chain(&inc).then_some(inc)
}

#[test]
fn reverse_levels_of_reversed_rows_equal_those_of_the_ordered_network() {
    let mut n = 0;
    for (name, aig) in inputs() {
        let Some(mut inc) = network(&aig) else {
            continue;
        };
        n += 1;
        let new_of = reversed(&inc);
        let mut rev = inc.clone();
        rev.permute(&new_of, inc.num_ids());
        assert!(
            inc.aux().topo(),
            "{name}: the ordered network is topological"
        );
        assert!(!rev.aux().topo(), "{name}: reversed rows are not");
        inc.start_reverse_levels();
        rev.start_reverse_levels();
        assert_eq!(inc.aux().reverse_fallbacks(), 0, "{name}");
        assert_eq!(rev.aux().reverse_fallbacks(), 1, "{name}");
        for id in 0..inc.num_ids() {
            assert_eq!(
                rev.required_level(new_of[id as usize]),
                inc.required_level(id),
                "{name} node {id}"
            );
            // the levels stay the DFS of the outputs
            assert_eq!(
                rev.level(new_of[id as usize]),
                inc.level(id),
                "{name} level {id}"
            );
        }
    }
    assert!(n >= 10, "{n} inputs");
}

fn simulate(inc: &IncAig) -> Vec<Vec<u64>> {
    let x = from_inc(inc);
    let mut s = 0x9E37_79B9_7F4A_7C15u64;
    let rows: Vec<Vec<u64>> = (0..x.num_inputs())
        .map(|_| {
            (0..4)
                .map(|_| {
                    s = s
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    s
                })
                .collect()
        })
        .collect();
    x.simulate(&rows)
}

#[test]
fn the_passes_give_the_same_network_on_the_reverse_dfs_and_on_the_linear_walk() {
    let mut n = 0;
    for (name, aig) in inputs() {
        let Some(inc) = network(&aig) else {
            continue;
        };
        n += 1;
        // the reversed rows, renumbered: topological again, in the order of their own walk
        let mut rev = inc.clone();
        rev.permute(&reversed(&inc), inc.num_ids());
        let unnumbered = rev.clone();
        rev.renumber();
        assert!(rev.aux().topo(), "{name}");
        // the same ids with the flag off take the reverse DFS: node for node the same answer
        let mut forced = rev.clone();
        forced.aux_mut().set_topo(false);
        let (a, b) = (
            rewrite_net(rev.clone(), RewriteParams::default()).0,
            rewrite_net(forced.clone(), RewriteParams::default()).0,
        );
        assert_eq!(observe(&a), observe(&b), "{name}: rewrite");
        assert_eq!(
            (a.aux().reverse_fallbacks(), b.aux().reverse_fallbacks()),
            (0, 1)
        );
        let (a, b) = (
            refactor_net(rev.clone(), RefactorParams::default())
                .unwrap()
                .0,
            refactor_net(forced.clone(), RefactorParams::default())
                .unwrap()
                .0,
        );
        assert_eq!(observe(&a), observe(&b), "{name}: refactor");
        assert_eq!(
            (a.aux().reverse_fallbacks(), b.aux().reverse_fallbacks()),
            (0, 1)
        );
        let p = ResubParams::new(8, 1);
        let (a, b) = (
            resub_net(rev.clone(), p).unwrap().0,
            resub_net(forced, p).unwrap().0,
        );
        assert_eq!(observe(&a), observe(&b), "{name}: resub");
        assert_eq!(
            (a.aux().reverse_fallbacks(), b.aux().reverse_fallbacks()),
            (0, 1)
        );
        // the rows as they are: the nodes are visited in another order on purpose, so the answer
        // is compared by function, and the reverse levels came from the reverse DFS
        let want = simulate(&inc);
        let r = rewrite_net(unnumbered.clone(), RewriteParams::default()).0;
        assert_eq!(r.aux().reverse_fallbacks(), 1, "{name}");
        assert_eq!(simulate(&r), want, "{name}: rewrite by function");
        let r = refactor_net(unnumbered.clone(), RefactorParams::default())
            .unwrap()
            .0;
        assert_eq!(r.aux().reverse_fallbacks(), 1, "{name}");
        assert_eq!(simulate(&r), want, "{name}: refactor by function");
        let r = resub_net(unnumbered, p).unwrap().0;
        assert_eq!(r.aux().reverse_fallbacks(), 1, "{name}");
        assert_eq!(simulate(&r), want, "{name}: resub by function");
    }
    assert!(n >= 10, "{n} inputs");
}

/// `a = x & y`, `h = a & z`, `b = y & z` (the newest): replacing `a` by `b` makes `h` read a
/// node with a greater id.
fn onto_newer(mut s: IncAig) -> (IncAig, u32, LocalLit) {
    let (x, y, z) = (s.input(0), s.input(1), s.input(2));
    let a = s.and(x, y);
    let h = s.and(a, z);
    let b = s.and(y, z);
    s.push_output(h);
    s.push_output(b);
    (s, a.node(), b)
}

#[test]
fn a_replace_onto_a_newer_gate_clears_the_flag_and_a_renumber_sets_it() {
    let (mut s, a, b) = onto_newer(IncAig::new(3));
    assert!(s.aux().topo());
    s.replace(a, b, true);
    assert!(!s.aux().topo(), "h reads a gate with a greater id");
    s.renumber();
    assert!(s.aux().topo());

}

#[test]
fn a_replace_by_an_older_node_keeps_the_flag() {
    let (mut s, _, b) = onto_newer(IncAig::new(3));
    let older = s.input(0);
    // b is replaced by an input: its readers read an older node
    s.replace(b.node(), older, true);
    assert!(s.aux().topo());
}
