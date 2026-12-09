//! Tests of the summaries of the loop search. The reference is the summary as it was before
//! the bitset pass: one cone search per output port.

#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use std::collections::BTreeSet;

use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed, TestRunner};

use super::*;
use crate::{BitIr, Lit, NodeKind};

/// The summaries and the loops found by the bitset pass or, with `reference`, by the
/// per-output search. Every module is summarised.
fn run(ir: &BitIr, reference: bool) -> (Vec<Option<Summary>>, usize) {
    let mut v = Verifier::new(ir);
    let (order, _) = v.hierarchy_order();
    let mut loops = Loops::new(&v, false);
    for m in order {
        if reference {
            loops.cycles(&v, m, None);
            reference_summary(&mut loops, &v, m);
        } else {
            loops.module(&v, m, true);
        }
    }
    (loops.summaries, loops.found.len())
}

fn reference_summary(loops: &mut Loops, v: &Verifier<'_>, m: u32) {
    let ir = v.ir;
    let mut summary: Summary = Vec::new();
    for &p in &v.outs[m as usize] {
        let mut seen = BTreeSet::new();
        let mut reads = BTreeSet::new();
        let mut todo = Vec::new();
        Loops::dep(v, m, *ir.ports.driver.get(p), &mut todo);
        while let Some(n) = todo.pop() {
            if !seen.insert(n) {
                continue;
            }
            if *ir.nodes.kind.get(n) == NodeKind::Input {
                let port = ir.nodes.fanin.get(n)[0];
                if port < ir.ports.dir.len() && *ir.ports.dir.get(port) == BitPortDir::In {
                    reads.insert(v.in_index[port as usize]);
                }
            }
            loops.deps(v, n, &mut todo);
        }
        summary.push(reads.into_iter().collect());
    }
    loops.summaries[m as usize] = Some(summary);
}

#[test]
fn summary_of_a_loop_reads_every_input_in_it() {
    // x = a & y, y = x ^ c, outputs y and a: the loop x, y reads a and c.
    let mut ir = BitIr::new();
    let l = ir.add_module("leaf");
    let a = ir.add_input(l, "a", 0).unwrap();
    let b = ir.add_input(l, "b", 0).unwrap();
    let c = ir.add_input(l, "c", 0).unwrap();
    let x = ir.and(l, a, b, None).unwrap();
    let y = ir.xor(l, x, c, None).unwrap();
    ir.add_output(l, "o", 0, y).unwrap();
    ir.add_output(l, "p", 0, a).unwrap();
    // Close the loop: x reads y instead of b.
    let mut f = [a.raw(), y.raw()];
    f.sort_unstable();
    ir.nodes.fanin.set(x.node().raw(), f);
    let top = ir.add_module("top");
    let ins: Vec<Lit> = (0..3).map(|i| ir.add_input(top, "i", i).unwrap()).collect();
    ir.inst(top, l, "u", &ins).unwrap();
    let (s, found) = run(&ir, false);
    assert_eq!(s[l.raw() as usize], Some(vec![vec![0, 2], vec![0]]));
    assert_eq!(found, 1);
    assert_eq!((s, found), run(&ir, true));
}

/// One module: inputs, the gates, and the output drivers, as indices into the nodes made so
/// far. The first operand of a gate is mostly the node before it, so that most nodes are in
/// the cone of the last one, which is always an output.
#[derive(Clone, Debug)]
struct Spec {
    ins: usize,
    gates: Vec<(bool, usize, usize, bool, bool)>,
    outs: Vec<usize>,
    pins: Vec<usize>,
    /// Pairs of a gate and one of its readers: the gate is rewired to read the reader.
    loops: Vec<(usize, usize)>,
}

fn spec() -> impl Strategy<Value = Spec> {
    (
        1usize..6,
        proptest::collection::vec(
            (
                any::<bool>(),
                any::<usize>(),
                any::<usize>(),
                any::<bool>(),
                any::<bool>(),
            ),
            2..14,
        ),
        proptest::collection::vec(any::<usize>(), 0..4),
        proptest::collection::vec(any::<usize>(), 6),
        proptest::collection::vec((any::<usize>(), any::<usize>()), 0..4),
    )
        .prop_map(|(ins, gates, outs, pins, loops)| Spec {
            ins,
            gates,
            outs,
            pins,
            loops,
        })
}

/// Builds a leaf, a middle and a top module, each instantiating the one before.
fn build(specs: &[Spec]) -> BitIr {
    let mut ir = BitIr::new();
    let mut callee: Option<(crate::BModuleId, usize)> = None;
    for s in specs {
        let m = ir.add_module("m");
        let mut pool: Vec<Lit> = (0..s.ins)
            .map(|i| ir.add_input(m, "i", u32::try_from(i).unwrap()).unwrap())
            .collect();
        if let Some((c, n)) = callee {
            let pins: Vec<Lit> = (0..n)
                .map(|i| pool[s.pins[i % s.pins.len()] % pool.len()])
                .collect();
            let (_, outs) = ir.inst(m, c, "u", &pins).unwrap();
            pool.extend(outs);
        }
        for (i, &(xor, a, b, na, nb)) in s.gates.iter().enumerate() {
            let x = if i % 2 == 0 {
                *pool.last().unwrap()
            } else {
                pool[a % pool.len()]
            };
            let y = pool[b % pool.len()];
            let (x, y) = (if na { x.not() } else { x }, if nb { y.not() } else { y });
            let g = if xor {
                ir.xor(m, x, y, None)
            } else {
                ir.and(m, x, y, None)
            };
            pool.push(g.unwrap());
        }
        let last = *pool.last().unwrap();
        ir.add_output(m, "o", 0, last).unwrap();
        for (k, &o) in (1u32..).zip(&s.outs) {
            ir.add_output(m, "o", k, pool[o % pool.len()]).unwrap();
        }
        for &(g, r) in &s.loops {
            let gates: Vec<_> = ir
                .nodes_of(m)
                .into_iter()
                .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
                .collect();
            let g = gates[g % gates.len()];
            let readers: Vec<_> = gates
                .iter()
                .copied()
                .filter(|&n| {
                    ir.nodes
                        .fanin
                        .get(n.raw())
                        .iter()
                        .any(|&f| f >> 1 == g.raw())
                })
                .collect();
            if readers.is_empty() {
                continue;
            }
            let reader = readers[r % readers.len()];
            let mut f = *ir.nodes.fanin.get(g.raw());
            f[0] = Lit::new(reader, false).raw();
            f.sort_unstable();
            ir.nodes.fanin.set(g.raw(), f);
        }
        callee = Some((m, s.ins));
    }
    ir
}

/// The bitset pass gives the summaries and the loops of the per-output search, also on
/// modules with loops through logic, and across two levels of hierarchy. At least a quarter
/// of the cases have a loop and a summary that reads an input.
#[test]
fn summaries_equal_reference() {
    let mut runner = TestRunner::new(Config {
        cases: 256,
        rng_seed: RngSeed::Fixed(0x0148_0b17),
        ..Config::default()
    });
    let (cases, covered) = (std::cell::Cell::new(0u32), std::cell::Cell::new(0u32));
    runner
        .run(&proptest::collection::vec(spec(), 3), |specs| {
            let ir = build(&specs);
            let new = run(&ir, false);
            let old = run(&ir, true);
            cases.set(cases.get() + 1);
            if new.1 > 0
                && new
                    .0
                    .iter()
                    .flatten()
                    .flatten()
                    .any(|reads| !reads.is_empty())
            {
                covered.set(covered.get() + 1);
            }
            prop_assert_eq!(new, old);
            Ok(())
        })
        .unwrap();
    let (cases, covered) = (cases.get(), covered.get());
    eprintln!("loop coverage: {covered} of {cases}");
    assert!(
        covered * 4 >= cases,
        "only {covered} of {cases} cases have a loop and a summary"
    );
}
