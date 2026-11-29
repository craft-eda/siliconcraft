//! The port of ABC `refactor`: the reconvergence-driven cut, the pass and the parity with the
//! recorded output of ABC.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers on small fixed inputs"
)]

use sc_aiger::{Aig, AigAnd};
use sc_logic::OutSlot;
use sc_logic::Xag;
use sc_logic::cut::reconv_cut;
use sc_logic::inc::IncAig;
use sc_logic::net::from_aig;
use sc_logic::parity::{
    Compare, Verdict, check, data_dir, equivalent, read_aig, refactor_inputs, rows,
};
use sc_logic::prelude::*;
use sc_logic::refactor::{RefactorParams, refactor};
use sc_logic::{LocalLit, NetError};

fn port(p: RefactorParams) -> impl Fn(&Aig) -> Result<Xag, NetError> {
    move |aig| Ok(refactor(&from_aig(aig)?, p)?.0)
}

/// Whether the outputs are equal (exhaustive up to 16 inputs, else on seeded patterns).
fn same(a: &Xag, b: &Xag) -> Result<bool, String> {
    equivalent(a, b).map(|r| r.0)
}

fn depth(x: &Xag) -> u32 {
    let mut lv = vec![0u32; x.num_nodes() as usize];
    for (n, g) in x.gates() {
        lv[n as usize] = 1 + lv[g.fanins[0].node() as usize].max(lv[g.fanins[1].node() as usize]);
    }
    x.outputs()
        .iter()
        .map(|o| lv[o.node() as usize])
        .max()
        .unwrap_or(0)
}

#[test]
fn refactor_is_node_for_node_the_output_of_abc_refactor() {
    let reports = check(
        &data_dir(),
        "refactor",
        Compare::Isomorphic,
        &port(RefactorParams::default()),
    )
    .unwrap();
    assert_eq!(reports.len(), refactor_inputs().len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        assert_eq!(r.ours, r.reference, "{}", r.name);
    }
    assert_eq!(
        reports.iter().map(|r| r.ours).collect::<Vec<_>>(),
        vec![
            2, 24, 54, 39, 12, 12, 52, 148, 558, 80, 17, 97, 15, 58, 97, 209, 111, 75
        ]
    );
}

#[test]
fn refactor_z_is_node_for_node_the_output_of_abc_refactor_z() {
    let reports = check(
        &data_dir(),
        "refactor_z",
        Compare::Isomorphic,
        &port(RefactorParams::zeros()),
    )
    .unwrap();
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
    }
    assert_eq!(
        reports.iter().map(|r| r.ours).collect::<Vec<_>>(),
        vec![
            2, 24, 54, 39, 12, 12, 52, 148, 558, 70, 17, 95, 15, 59, 97, 208, 111, 75
        ]
    );
}

#[test]
fn the_recorded_rows_name_their_source() {
    for (pass, flag) in [("refactor", "refactor;"), ("refactor_z", "refactor -z;")] {
        let rs = rows(&data_dir(), pass).unwrap();
        assert_eq!(rs.len(), refactor_inputs().len());
        for r in rs {
            assert!(r.command.contains(flag), "{}", r.name);
            assert_eq!(r.tool, "abc");
            assert_eq!(r.commit.len(), 40);
        }
    }
}

#[test]
fn the_pass_shrinks_what_strash_leaves_and_never_deepens_it() {
    let mut shrunk = 0;
    for r in rows(&data_dir(), "refactor").unwrap() {
        let before = from_aig(&read_aig(&r.input).unwrap()).unwrap();
        let after = refactor(&before, RefactorParams::default()).unwrap().0;
        assert!(after.num_gates() <= before.num_gates(), "{}", r.name);
        assert!(depth(&after) <= depth(&before), "{}: depth", r.name);
        shrunk += usize::from(after.num_gates() < before.num_gates());
        // the function of every output is kept
        assert_eq!(same(&before, &after), Ok(true), "{}", r.name);
    }
    assert!(shrunk >= 6, "{shrunk} rows shrink");
}

#[test]
fn another_cone_size_still_keeps_the_function() {
    let small = [
        "adder4", "mult3", "parity8", "rand_a", "rand_b", "sop_a", "sop_b",
    ];
    for r in rows(&data_dir(), "refactor")
        .unwrap()
        .iter()
        .filter(|r| small.contains(&r.name.as_str()))
    {
        let before = from_aig(&read_aig(&r.input).unwrap()).unwrap();
        for n in [3, 6, 15] {
            let p = RefactorParams {
                node_size_max: n,
                ..RefactorParams::zeros()
            };
            let after = refactor(&before, p).unwrap().0;
            assert_eq!(same(&before, &after), Ok(true), "{} N={n}", r.name);
        }
    }
}

#[test]
fn without_the_level_rule_a_sum_of_products_may_get_deeper_and_smaller() {
    let sop = refactor_inputs()
        .into_iter()
        .find(|(n, _)| n == "sop_c")
        .unwrap()
        .1;
    let x = from_aig(&sop).unwrap();
    let keep = refactor(&x, RefactorParams::default()).unwrap().0;
    let free = refactor(
        &x,
        RefactorParams {
            update_level: false,
            ..RefactorParams::default()
        },
    )
    .unwrap()
    .0;
    assert!(depth(&keep) <= depth(&x));
    assert!(free.num_gates() <= keep.num_gates());
    assert_eq!(same(&x, &free), Ok(true));
}

#[test]
fn a_wrong_port_is_not_the_output_of_abc() {
    // the rows of `refactor -z` do not match the port without `-z`
    let e = check(
        &data_dir(),
        "refactor_z",
        Compare::Isomorphic,
        &port(RefactorParams::default()),
    )
    .unwrap_err();
    assert!(e.contains("rand_c"), "{e}");
}

#[test]
fn zero_gain_moves_are_taken_only_for_min_saved_zero() {
    let x = from_aig(&refactor_inputs().into_iter().nth(9).unwrap().1).unwrap();
    let z = RefactorParams {
        min_saved: 0,
        ..RefactorParams::default()
    };
    // `-M 0` is `-z`
    assert_eq!(
        refactor(&x, z).unwrap().0.num_gates(),
        refactor(&x, RefactorParams::zeros()).unwrap().0.num_gates()
    );
    let big = RefactorParams {
        min_saved: 1000,
        ..RefactorParams::default()
    };
    // a high bar leaves only the constants (always taken) and gives a larger network
    let (high, hs) = refactor(&x, big).unwrap();
    let (low, ls) = refactor(&x, RefactorParams::default()).unwrap();
    assert!(hs.refactored < ls.refactored);
    assert!(high.num_gates() > low.num_gates());
    assert_eq!(same(&x, &high), Ok(true));
}

#[test]
fn a_constant_cone_becomes_the_constant() {
    // (a & b) & (a & !b) is 0 over its two leaves; the one-level hash does not see it
    let aig = Aig {
        max_var: 5,
        inputs: vec![2, 4],
        outputs: vec![10],
        ands: vec![
            AigAnd {
                lhs: 6,
                rhs0: 4,
                rhs1: 2,
            },
            AigAnd {
                lhs: 8,
                rhs0: 5,
                rhs1: 2,
            },
            AigAnd {
                lhs: 10,
                rhs0: 8,
                rhs1: 6,
            },
        ],
        ..Aig::default()
    };
    let x = from_aig(&aig).unwrap();
    assert!(x.num_gates() >= 1);
    let (y, stats) = refactor(&x, RefactorParams::default()).unwrap();
    assert_eq!(y.num_gates(), 0);
    assert_eq!(y.outputs(), &[LocalLit::FALSE]);
    assert!(stats.refactored >= 1);
}

#[test]
fn a_network_with_an_xor_and_a_wrong_cone_size_are_refused() {
    let mut x = Xag::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let o = x.xor(a, b);
    x.add_output(o);
    let e = refactor(&x, RefactorParams::default()).unwrap_err();
    assert!(e.0.contains("XOR"), "{}", e.0);
    for n in [0, 1, 16] {
        let e = refactor(
            &Xag::new(2),
            RefactorParams {
                node_size_max: n,
                ..RefactorParams::default()
            },
        )
        .unwrap_err();
        assert!(e.0.contains("cone size"), "{}", e.0);
    }
}

#[test]
fn the_pass_is_deterministic() {
    let x = from_aig(&refactor_inputs().into_iter().nth(17).unwrap().1).unwrap();
    let a = refactor(&x, RefactorParams::zeros()).unwrap();
    let b = refactor(&x, RefactorParams::zeros()).unwrap();
    assert_eq!(a.1, b.1);
    assert!(sc_logic::isomorphic(&a.0, &b.0));
}

/// A chain `((x0 & x1) & x2) & x3 ...` of `n` inputs, with a second output that reads node
/// `extra_reader` of the chain.
fn chain(n: u32, extra_reader: Option<u32>) -> IncAig {
    let mut a = IncAig::new(n);
    a.add_output();
    if extra_reader.is_some() {
        a.add_output();
    }
    let mut acc = a.input(0);
    let mut nodes = Vec::new();
    for i in 1..n {
        let x = a.input(i);
        acc = a.and(acc, x);
        nodes.push(acc);
    }
    a.set_output(OutSlot(0), acc);
    if let Some(k) = extra_reader {
        a.set_output(OutSlot(1), nodes[k as usize]);
    }
    a
}

#[test]
fn the_cut_of_a_chain_goes_down_to_the_inputs_up_to_the_limit() {
    let a = chain(8, None);
    let root = a.output(0).node();
    // every step costs one new leaf; the limit stops it
    let leaves = reconv_cut(&a, root, 4, 2).unwrap();
    assert_eq!(leaves.len(), 4);
    let leaves = reconv_cut(&a, root, 10, 2).unwrap();
    assert_eq!(leaves.len(), 8);
    assert!(leaves.iter().all(|&l| !a.is_and(l)));
}

#[test]
fn a_leaf_with_many_fanouts_is_not_expanded_when_it_brings_two_new_leaves() {
    // the second node of the chain is read by the root chain and by a second output
    let a = chain(5, Some(1));
    let root = a.output(0).node();
    // with the fanout stop at 1 the shared node (two fanouts) stays a leaf
    let stop1 = reconv_cut(&a, root, 10, 1).unwrap();
    let stop2 = reconv_cut(&a, root, 10, 2).unwrap();
    assert!(stop1.len() < stop2.len(), "{stop1:?} {stop2:?}");
    assert!(stop1.iter().any(|&l| a.is_and(l)));
    assert!(stop2.iter().all(|&l| !a.is_and(l)));
}

#[test]
fn a_reconvergent_leaf_costs_nothing_and_is_taken_first() {
    // root = (a & b) & (a & c)
    let mut n = IncAig::new(3);
    n.add_output();
    let (a, b, c) = (n.input(0), n.input(1), n.input(2));
    let ab = n.and(a, b);
    let ac = n.and(a, c);
    let r = n.and(ab, ac);
    n.set_output(OutSlot(0), r);
    let leaves = reconv_cut(&n, r.node(), 10, 2).unwrap();
    // ab and ac both cost 2: ab goes first (the first of equal cost and level), its fanins a and
    // b join at the end; then ac costs 1 (a is inside) and c joins
    assert_eq!(leaves, vec![a.node(), b.node(), c.node()]);
}
