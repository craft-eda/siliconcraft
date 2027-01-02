//! The cell function encoder against `Function::eval` on every assignment, and the two ways a
//! function cannot be read.

#![allow(clippy::unwrap_used, reason = "tests")]

use craft_db::library::{Aig, FnVar, Function};
use craft_kernel::Job;
use craft_sat::{BadNode, BatSolver, Budget, Circuit, Lit, SatResult, SatSolver, Wide};
use sc_netlist_logic::function::{FnCut, function};

fn sat(c: &mut Circuit, assume: &[Lit]) -> bool {
    match c
        .solver_mut()
        .solve(assume, Budget::UNLIMITED, &Job::default())
        .unwrap()
    {
        SatResult::Sat(_) => true,
        SatResult::Unsat(_) => false,
        SatResult::Exhausted => panic!("exhausted"),
    }
}

/// The output of `f` over fresh inputs has the value of `Function::eval` at every assignment.
fn agrees(f: &Function, what: &str) {
    let n = f.vars().len();
    let mut c = Circuit::new(BatSolver::new());
    let ins: Vec<Lit> = (0..n).map(|_| c.fresh()).collect();
    let out = function(&mut c, f, &ins).unwrap();
    for a in 0..1usize << n {
        let want = f.eval(&|v| match v {
            FnVar::Pin(p) => a >> p & 1 == 1,
            FnVar::State(_) => false,
        });
        let mut at: Vec<Lit> = ins
            .iter()
            .enumerate()
            .map(|(j, &l)| if a >> j & 1 == 1 { l } else { !l })
            .collect();
        at.push(if want { !out } else { out });
        assert!(!sat(&mut c, &at), "{what}: wrong value possible at {a}");
        at.pop();
        at.push(if want { out } else { !out });
        assert!(sat(&mut c, &at), "{what}: right value impossible at {a}");
    }
}

fn pins(n: u16) -> Vec<FnVar> {
    (0..n).map(FnVar::Pin).collect()
}

#[test]
fn every_table_of_three_variables_is_encoded_as_it_evaluates() {
    for bits in 0..256u64 {
        let f = Function::TruthTable {
            vars: pins(3),
            bits,
        };
        agrees(&f, &format!("table {bits:#04x}"));
    }
}

#[test]
fn a_graph_reads_its_nodes_in_order() {
    // Nodes: 1..=3 the variables, 4 = a & !b, 5 = n4 & c, 6 = !n5 & b. Output: !n6.
    let f = Function::Aig(Aig {
        vars: pins(3),
        ands: vec![[2, 5], [8, 6], [11, 4]],
        output: 13,
    });
    agrees(&f, "three ands");
    let g = Function::Aig(Aig {
        vars: pins(2),
        ands: vec![[2, 4]],
        output: 6,
    });
    agrees(&g, "and");
}

#[test]
fn a_function_that_cannot_be_read_is_an_error_with_its_numbers() {
    let mut c = Circuit::new(BatSolver::new());
    let ins: Vec<Lit> = (0..7).map(|_| c.fresh()).collect();
    let wide = Function::TruthTable {
        vars: pins(7),
        bits: 0,
    };
    assert_eq!(
        function(&mut c, &wide, &ins),
        Err(FnCut::Wide(Wide { inputs: 7 }))
    );
    // Node 4 is the first and-node; a literal of node 5 is not built yet.
    let bad = Function::Aig(Aig {
        vars: pins(2),
        ands: vec![[2, 4]],
        output: 10,
    });
    assert_eq!(
        function(&mut c, &bad, &ins[..2]),
        Err(FnCut::BadNode(BadNode { lit: 10 }))
    );
}

#[test]
fn a_graph_with_constant_and_repeated_inputs_is_folded_to_the_right_function() {
    // Node 0 is false, so literal 1 is true; node 1 is `a` and the first and-node is node 2.
    for (ands, output, what) in [
        (vec![[2, 1]], 4, "a & 1"),
        (vec![[1, 2]], 4, "1 & a"),
        (vec![[2, 3]], 4, "a & !a"),
        (vec![[2, 0]], 4, "a & 0"),
        (vec![[2, 1], [4, 4]], 6, "(a & 1) & (a & 1)"),
        (vec![[2, 1]], 5, "!(a & 1)"),
    ] {
        let f = Function::Aig(Aig {
            vars: pins(1),
            ands,
            output,
        });
        agrees(&f, what);
    }
}
