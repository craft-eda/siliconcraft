//! The `topo` flag of a network and the reverse levels of a body whose rows are not in
//! topological order: the reverse levels of the reverse DFS of ABC equal those of the ordered
//! network, the flag follows the edits, and the passes agree after a renumber.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test, and the test networks are small"
)]

use sc_bit::flat::Serial;
use sc_bit::{BModuleId, BitIr, Lit};
use sc_logic::inc::IncAig;
use sc_logic::prelude::*;
use sc_logic::refactor::{RefactorParams, refactor_net};
use sc_logic::resub::{ResubParams, resub_net};
use sc_logic::rwr::{RewriteParams, from_inc, rewrite_net, to_inc};
use sc_logic::{BitNet, LocalLit, from_aig, parity};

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

/// The module of `inc` with its gate rows in reverse order: rows first, operands after.
fn reversed_module(inc: &IncAig) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let mut lits: Vec<Lit> = vec![Lit::FALSE];
    for i in 0..inc.num_inputs() {
        lits.push(ir.add_input(m, "i", i).unwrap());
    }
    let first = lits.len();
    let n = inc.num_ids() as usize;
    lits.resize(n, Lit::FALSE);
    for k in (first..n).rev() {
        lits[k] = ir.and(m, Lit::TRUE, Lit::TRUE, None).unwrap();
    }
    let conv = |lits: &[Lit], l: LocalLit| {
        Lit::from_raw(lits[l.node() as usize].raw() ^ u32::from(l.is_compl()))
    };
    for k in first..n {
        let f = inc.gate_of(k as u32).unwrap().fanins;
        // operand 1 first: a write sorts the pair, and the placeholder is the smallest literal
        for i in [1, 0] {
            ir.set_fanin(lits[k].node(), i, conv(&lits, f[i])).unwrap();
        }
    }
    for k in 0..inc.num_outputs() {
        ir.add_output(m, "o", k, conv(&lits, inc.output(k)))
            .unwrap();
    }
    (ir, m)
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

#[test]
fn a_session_on_reversed_rows_has_the_reverse_levels_of_incaig_and_renumber_sets_the_flag() {
    let mut n = 0;
    for (name, aig) in inputs() {
        let Some(mut inc) = network(&aig) else {
            continue;
        };
        n += 1;
        let new_of = reversed(&inc);
        let (mut ir, m) = reversed_module(&inc);
        let (mut net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
        assert!(
            !net.aux().topo(),
            "{name}: the open finds the reversed rows"
        );
        net.start_reverse_levels();
        inc.start_reverse_levels();
        assert_eq!(net.aux().reverse_fallbacks(), 1, "{name}");
        for id in 0..inc.num_ids() {
            assert_eq!(
                net.required_level(new_of[id as usize]),
                inc.required_level(id),
                "{name} node {id}"
            );
        }
        net.stop_reverse_levels();
        inc.stop_reverse_levels();
        // after the renumber the two are the same network, and the flag is on again
        // (the operands of the reversed network are in another order, so its walk from the
        // outputs numbers the nodes in another order than the ordered network's)
        let mut twin = inc.clone();
        twin.permute(&new_of, inc.num_ids());
        net.renumber();
        twin.renumber();
        assert!(net.aux().topo() && twin.aux().topo(), "{name}");
        // the order of the readers in a list depends on how the rows were read, so the lists
        // are compared as sets
        let shape = |s: &dyn Fn(u32) -> (String, Vec<String>, u32)| {
            (0..twin.num_ids()).map(s).collect::<Vec<_>>()
        };
        let of = |o: String, mut f: Vec<String>, l: u32| {
            f.sort();
            (o, f, l)
        };
        assert_eq!(
            shape(&|i| of(
                format!("{:?}", net.obj(i)),
                net.fanouts(i).iter().map(|r| format!("{r:?}")).collect(),
                net.level(i)
            )),
            shape(&|i| of(
                format!("{:?}", twin.obj(i)),
                twin.fanouts(i).iter().map(|r| format!("{r:?}")).collect(),
                twin.level(i)
            )),
            "{name} after renumber"
        );
        net.start_reverse_levels();
        assert_eq!(
            net.aux().reverse_fallbacks(),
            1,
            "{name}: no second fallback"
        );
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

    // the same on the rows of a module
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let [x, y, z] = [0, 1, 2].map(|i| ir.add_input(m, "i", i).unwrap());
    let a = ir.and(m, x, y, None).unwrap();
    let h = ir.and(m, a, z, None).unwrap();
    let b = ir.and(m, y, z, None).unwrap();
    ir.add_output(m, "o", 0, h).unwrap();
    ir.add_output(m, "o", 1, b).unwrap();
    let (mut net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
    assert!(net.aux().topo());
    net.replace(4, LocalLit::new(6, false), true);
    assert!(!net.aux().topo());
    net.renumber();
    assert!(net.aux().topo());
}

#[test]
fn a_replace_by_an_older_node_keeps_the_flag() {
    let (mut s, _, b) = onto_newer(IncAig::new(3));
    let older = s.input(0);
    // b is replaced by an input: its readers read an older node
    s.replace(b.node(), older, true);
    assert!(s.aux().topo());
}

#[test]
fn the_open_checks_every_block_of_ids() {
    // 140 000 gates over the inputs only: three blocks of 65 536 ids, none reads a later row
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins: Vec<Lit> = (0..600).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let mut rows = Vec::new();
    'outer: for i in 0..ins.len() {
        for j in i + 1..ins.len() {
            if rows.len() == 140_000 {
                break 'outer;
            }
            rows.push(ir.and(m, ins[i], ins[j], None).unwrap());
        }
    }
    for (k, r) in rows.iter().enumerate().take(4) {
        ir.add_output(m, "o", k as u32, *r).unwrap();
    }
    let (net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
    assert!(net.aux().topo());
    drop(net);
    // a row in the last block reads a later row of the module
    let late = rows[139_990];
    let later = rows[139_995];
    ir.set_fanin(late.node(), 1, later).unwrap();
    let (net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
    assert!(!net.aux().topo(), "the violation is in the third block");
}
