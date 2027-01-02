//! The clauses of an and-inverter graph that grows between calls.

use craft_bv::aig::{Aig, Cnf, Edge, FALSE};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget, Lit, SatResult, SatSolver};

fn step(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

/// A random graph over `n` inputs; edges are picked from the whole list so far.
fn grow(g: &mut Aig, edges: &mut Vec<Edge>, state: &mut u64, gates: usize) {
    for _ in 0..gates {
        let mut pick = || {
            let e = edges[step(state) as usize % edges.len()];
            if step(state).is_multiple_of(2) { !e } else { e }
        };
        let (a, b, c) = (pick(), pick(), pick());
        // Many if-then-else shapes, because they are the encoding with inner nodes.
        let e = if step(state).is_multiple_of(2) {
            g.ite(a, b, c)
        } else {
            g.and(a, b)
        };
        edges.push(e);
    }
}

/// Every assignment of the inputs that makes all `roots` 1 is a model of the clauses with those
/// inputs fixed, and no other is.
fn check(g: &Aig, inputs: &[Edge], cnf: &Cnf, s: &mut BatSolver, roots: &[Edge]) {
    let job = Job::default();
    for n in 0..1u32 << inputs.len() {
        let value = |e: Edge| {
            inputs
                .iter()
                .position(|&i| i == e)
                .is_some_and(|p| n >> p & 1 == 1)
        };
        let want = g.eval(roots, value).into_iter().all(|b| b);
        // Fix the inputs that have a variable; the others do not occur in a clause.
        let assume: Vec<Lit> = inputs
            .iter()
            .enumerate()
            .filter_map(|(p, &e)| cnf.var_of(e).map(|v| Lit::new(v, n >> p & 1 == 1)))
            .collect();
        let got = matches!(
            s.solve(&assume, Budget::UNLIMITED, &job).unwrap(),
            SatResult::Sat(_)
        );
        assert_eq!(got, want, "inputs {n:b}");
    }
}

#[test]
fn clauses_added_in_rounds_mean_the_same_as_the_roots_together() {
    for seed in 1..400u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut g = Aig::default();
        let inputs: Vec<Edge> = (0..5).map(|_| g.input()).collect();
        let mut edges = inputs.clone();
        let (mut cnf, mut s) = (Cnf::default(), BatSolver::new());
        let mut roots: Vec<Edge> = Vec::new();
        for round in 0..3 {
            grow(&mut g, &mut edges, &mut state, 6 + round * 4);
            // Roots that are likely to be satisfiable together: single edges of the graph.
            let new: Vec<Edge> = (0..=step(&mut state) % 2)
                .map(|_| edges[edges.len() - 1 - step(&mut state) as usize % 4])
                .collect();
            roots.extend(&new);
            if !cnf.add_roots(&g, &new, &mut s) {
                assert!(new.contains(&FALSE), "only the constant 0 is refused");
                break;
            }
            check(&g, &inputs, &cnf, &mut s, &roots);
        }
    }
}

#[test]
fn an_inner_node_of_an_if_then_else_that_a_later_root_uses_gets_its_clauses() {
    let mut g = Aig::default();
    let inputs: Vec<Edge> = (0..3).map(|_| g.input()).collect();
    let (c, a, b) = (inputs[0], inputs[1], inputs[2]);
    let (mut cnf, mut s) = (Cnf::default(), BatSolver::new());
    // The inner node is `c & !a`; the if-then-else folds it.
    let inner = g.and(c, !a);
    // A root that is a conjunction is split, so the complement is the root.
    let ite = !g.ite(c, a, b);
    assert!(cnf.add_roots(&g, &[ite], &mut s));
    assert!(cnf.var_of(inner).is_none(), "the inner node was folded");
    assert!(cnf.add_roots(&g, &[!inner], &mut s));
    assert!(cnf.var_of(inner).is_some());
    check(&g, &inputs, &cnf, &mut s, &[ite, !inner]);
}
