//! `ConeSim`: the union cone of some literals, against `simulate` on the whole module.

#![allow(
    clippy::unwrap_used,
    reason = "tests: a failed unwrap is a failed test"
)]

use craft_bit::{BModuleId, BitIr, Lit};
use sc_check::{ConeSim, LocalIndex, comb_cut, keyed, simulate};

/// 40 inputs and a chain of gates over them; returns the module, the inputs and every node.
fn chain(gates: usize) -> (BitIr, BModuleId, Vec<Lit>, Vec<Lit>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let ins: Vec<Lit> = (0..40).map(|i| ir.add_input(m, "x", i).unwrap()).collect();
    let mut all = ins.clone();
    for k in 0..gates {
        let a = all[all.len() - 1 - k % 5];
        let b = ins[(k * 7) % 40];
        let g = if k % 3 == 0 {
            ir.xor(m, a, b.not(), None).unwrap()
        } else {
            ir.and(m, a.not(), b, None).unwrap()
        };
        all.push(g);
    }
    let last = *all.last().unwrap();
    ir.add_output(m, "y", 0, last).unwrap();
    (ir, m, ins, all)
}

#[test]
fn the_values_of_a_cone_are_those_of_the_whole_module_under_rows_keyed_by_node() {
    let (ir, m, _, all) = chain(300);
    let cut = comb_cut(&ir, m);
    let whole = keyed(5, cut.inputs.iter().map(|p| u64::from(p.1.node().raw())), 3);
    let want = simulate(&ir, m, &cut, &whole).unwrap();
    let lits = [all[100], all[250].not(), all[40]];
    let cone = ConeSim::new(&ir, m, &lits).unwrap();
    let want_ix =
        LocalIndex::of_nodes(LocalIndex::cone_nodes(&ir, m, lits.iter().copied()).unwrap());
    assert_eq!(cone.index(), &want_ix);
    let pats = keyed(5, cone.leaves().iter().map(|n| u64::from(n.raw())), 3);
    let got = cone.run(&pats).unwrap();
    for l in lits {
        for w in 0..3 {
            assert_eq!(got.word(l, w), want.word(l, w), "{l:?} word {w}");
        }
    }
    assert!(
        want.word(lits[0], 0).unwrap() != 0,
        "the cone computes something"
    );
}

#[test]
fn a_cone_has_the_leaves_it_reads_and_no_more() {
    let (ir, m, ins, all) = chain(4000);
    let small = ConeSim::new(&ir, m, &[all[44]]).unwrap();
    assert!(small.leaves().len() <= 6, "{} leaves", small.leaves().len());
    assert!(
        small
            .leaves()
            .iter()
            .all(|n| ins.iter().any(|i| i.node() == *n))
    );
    let big = ConeSim::new(&ir, m, &[all[4039]]).unwrap();
    assert!(big.leaves().len() > small.leaves().len());
}

#[test]
fn rows_that_do_not_match_the_leaves_are_refused() {
    let (ir, m, _, all) = chain(20);
    let cone = ConeSim::new(&ir, m, &[all[50]]).unwrap();
    let err = cone.run(&keyed(1, 0..1, 1)).unwrap_err();
    assert!(format!("{err:?}").contains("CHK0103"), "{err:?}");
}

#[test]
fn a_literal_of_another_module_is_refused() {
    let (mut ir, m, _, _) = chain(5);
    let other = ir.add_module("o");
    let x = ir.add_input(other, "z", 0).unwrap();
    let err = ConeSim::new(&ir, m, &[x]).err().unwrap();
    assert!(format!("{err:?}").contains("CHK0103"), "{err:?}");
}

#[test]
fn a_keyed_row_does_not_depend_on_the_other_keys() {
    let a = keyed(9, [3, 8], 2);
    let b = keyed(9, [8, 100, 3], 2);
    assert_eq!(a.row(0), b.row(2));
    assert_eq!(a.row(1), b.row(0));
}
