//! The port of ABC `&dc2` (the `dar` package): parity with the recorded output of ABC, the
//! library of subgraphs and the rules of the Aig package it stands on.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers on small fixed inputs"
)]

use sc_logic::dar::Dc2Params;
use sc_logic::dar_lib::DarLib;
use sc_logic::inc::IncAig;
use sc_logic::net::from_aig;
use sc_logic::parity::dc2_via_inc as dc2;
use sc_logic::parity::{Compare, Verdict, check, data_dir, dc2_inputs, equivalent, read_aig, rows};
use sc_logic::prelude::*;
use sc_logic::{LocalLit, NetError, Xag, depth};

fn port(update_level: bool) -> impl Fn(&sc_aiger::Aig) -> Result<Xag, NetError> {
    move |aig| dc2(&from_aig(aig)?, Dc2Params { update_level })
}

#[test]
fn dc2_is_node_for_node_the_output_of_abc() {
    let reports = check(&data_dir(), "dc2", Compare::Isomorphic, &port(true)).unwrap();
    assert_eq!(reports.len(), dc2_inputs().len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        assert_eq!(r.ours, r.reference, "{}", r.name);
    }
    // sizes of ABC on the rows, recorded
    assert_eq!(
        reports.iter().map(|r| r.ours).collect::<Vec<_>>(),
        vec![
            2, 24, 48, 21, 9, 10, 52, 133, 504, 68, 15, 77, 15, 57, 83, 173, 109, 81, 147, 90, 84,
            42, 30, 11, 89, 111, 74, 104, 88, 83
        ]
    );
}

#[test]
fn dc2_is_as_small_and_as_deep_as_abc_and_equivalent() {
    let reports = check(&data_dir(), "dc2", Compare::Equivalent, &port(true)).unwrap();
    for (r, row) in reports.iter().zip(rows(&data_dir(), "dc2").unwrap()) {
        let abc = from_aig(&read_aig(&row.expected).unwrap()).unwrap();
        let ours = port(true)(&read_aig(&row.input).unwrap()).unwrap();
        assert!(
            matches!(r.verdict, Verdict::Equivalent { .. }),
            "{}",
            r.name
        );
        let (a, b) = (ours.cleanup_dangling(), abc.cleanup_dangling());
        assert_eq!(
            (a.num_gates(), depth(&a, None).unwrap()),
            (b.num_gates(), depth(&b, None).unwrap()),
            "{}",
            r.name
        );
    }
}

#[test]
fn the_recorded_dc2_rows_name_their_source() {
    let rs = rows(&data_dir(), "dc2").unwrap();
    assert_eq!(rs.len(), dc2_inputs().len());
    for r in rs {
        assert!(r.command.contains("&get -n; &dc2; &put"), "{}", r.name);
        assert_eq!(r.commit.len(), 40);
    }
}

#[test]
fn the_function_is_kept_with_and_without_the_level_rule() {
    for (name, aig) in dc2_inputs() {
        let x = from_aig(&aig).unwrap();
        for level in [true, false] {
            let y = dc2(
                &x,
                Dc2Params {
                    update_level: level,
                },
            )
            .unwrap();
            assert!(equivalent(&x, &y).unwrap().0, "{name} {level}");
        }
    }
}

#[test]
fn a_constant_and_a_single_literal_come_back_unchanged() {
    let mut x = Xag::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let f = x.and(a, b);
    x.add_output(f);
    x.add_output(LocalLit::TRUE);
    x.add_output(a.not());
    let y = dc2(&x, Dc2Params::default()).unwrap();
    assert!(equivalent(&x, &y).unwrap().0);
    assert_eq!(y.cleanup_dangling().num_gates(), 1);
}

#[test]
fn an_xor_gate_is_refused() {
    let mut x = Xag::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let f = x.xor(a, b);
    x.add_output(f);
    assert!(dc2(&x, Dc2Params::default()).is_err());
}

#[test]
fn the_library_has_222_classes_and_keeps_five_subgraphs_but_in_one_class() {
    let lib = DarLib::get();
    let classes: std::collections::BTreeSet<usize> =
        (0..=0xFFFFu16).map(|t| lib.class(t)).collect();
    assert_eq!(classes.len(), 222);
    assert_eq!(classes.last(), Some(&221));
    let counts: Vec<usize> = (0..222).map(|c| lib.num_subgraphs(c)).collect();
    assert_eq!(counts.iter().filter(|&&n| n > 5).count(), 1);
    assert!(counts[1] > 5);
    assert_eq!(counts[0], 0, "the constants have no subgraph");
    assert!(counts[1..].iter().all(|&n| n >= 1));
    // the class of a function and of its complement and of a permutation of its inputs agree
    assert_eq!(lib.class(0x8888), lib.class(!0x8888u16));
    assert_eq!(lib.class(0x8888), lib.class(0xC0C0));
}

/// Inputs 1 to 4 are `a b c d`; returns the network and the literals.
fn base() -> (IncAig, [LocalLit; 4]) {
    let g = IncAig::new(4);
    let l = [g.input(0), g.input(1), g.input(2), g.input(3)];
    (g, l)
}

#[test]
fn replacing_by_a_new_node_moves_its_fanins_to_the_old_node() {
    let (mut g, [a, b, c, _]) = base();
    let x = g.and(a, b);
    let y = g.and(x, c);
    g.push_output(y);
    let n = g.and(a, c);
    g.aig_replace(x.node(), n, false);
    assert_eq!(g.fanins(x.node()), Some([a, c]));
    assert!(!g.is_live(n.node()));
    assert_eq!(g.refs(x.node()), 1);
    assert_eq!(g.num_ands(), 2);
    assert_eq!(g.level(x.node()), 1);
}

#[test]
fn replacing_by_a_node_in_use_pushes_the_buffer_through_the_fanouts() {
    let (mut g, [a, b, c, _]) = base();
    let x = g.and(a, b);
    let z = g.and(a, c);
    let y = g.and(x, c);
    g.push_output(y);
    g.push_output(z);
    g.aig_replace(x.node(), z, false);
    assert!(!g.is_live(x.node()), "the old node is gone with its buffer");
    let f = g.fanins(y.node()).unwrap();
    assert!(f.contains(&z) && f.contains(&c));
    assert_eq!(g.refs(z.node()), 2);
    assert_eq!(g.num_ands(), 2);
    assert!(!(0..g.num_ids()).any(|i| g.is_buf(i)));
}

#[test]
fn replacing_by_a_complemented_node_complements_the_edge_of_the_fanout() {
    let (mut g, [a, b, c, _]) = base();
    let x = g.and(a, b);
    let z = g.and(a, c);
    let y = g.and(x, c);
    g.push_output(y);
    g.push_output(z);
    g.aig_replace(x.node(), z.not(), false);
    let f = g.fanins(y.node()).unwrap();
    assert!(f.contains(&z.not()), "{f:?}");
}

#[test]
fn a_replacement_that_lowers_a_level_lowers_the_levels_of_the_fanouts() {
    let (mut g, [a, b, c, d]) = base();
    let x = g.and(a, b);
    let w = g.and(x, c);
    let y = g.and(w, d);
    g.push_output(y);
    assert_eq!(g.level(y.node()), 3);
    // w becomes a & c, one level lower
    let n = g.and(a, c);
    g.aig_replace(w.node(), n, false);
    assert_eq!(g.level(w.node()), 1);
    assert_eq!(g.level(y.node()), 2);
    assert!(!g.is_live(x.node()), "the old cone is deleted");
}

#[test]
fn the_mffc_stops_at_shared_nodes_and_never_labels_inputs() {
    let (mut g, [a, b, c, _]) = base();
    let x = g.and(a, b);
    let y = g.and(x, c);
    g.push_output(y);
    assert_eq!(g.aig_mffc_label(y.node(), &[]), 2);
    assert!(g.is_trav_current(x.node()) && g.is_trav_current(y.node()));
    assert!(!g.is_trav_current(a.node()));
    // a second reader of x leaves only y in the cone
    g.push_output(x);
    assert_eq!(g.aig_mffc_label(y.node(), &[]), 1);
    assert!(!g.is_trav_current(x.node()));
    // a leaf of the cut stops it as well, and the references are put back
    g.push_output(x.not());
    assert_eq!(g.aig_mffc_label(y.node(), &[x.node()]), 1);
    assert_eq!(g.refs(x.node()), 3);
}

#[test]
fn a_copy_in_the_order_of_a_walk_from_the_outputs_renumbers_the_nodes() {
    let (mut g, [a, b, c, d]) = base();
    let n1 = g.and(a, b);
    let n2 = g.and(c, d);
    let n3 = g.and(n1, n2);
    g.push_output(n2);
    g.push_output(n3);
    let h = g.aig_dup_dfs_copy();
    // inputs 1 to 4, then the cone of output 0, then the rest
    assert_eq!(h.fanins(5), Some([c, d]));
    assert_eq!(h.output(0), LocalLit::new(5, false));
    assert_eq!(h.fanins(6), Some([a, b]));
    assert_eq!(
        h.fanins(7),
        Some([LocalLit::new(5, false), LocalLit::new(6, false)])
    );
    assert_eq!(h.output(1), LocalLit::new(7, false));
}
