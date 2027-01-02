//! Factoring of covers: the function is kept, the shapes are the ones of ABC.

use craft_logic::Tt;
use craft_logic::factor::{DecEdge, DecGraph, factor, truth_to_graph};
use craft_logic::isop::{Cube, cover_function, neg_bit, pos_bit};

fn xorshift(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}

fn p(v: u8) -> Cube {
    pos_bit(v)
}

fn e(node: u32, compl: bool) -> DecEdge {
    DecEdge { node, compl }
}

#[test]
fn constants_are_constant_graphs() {
    let z = factor(&[], false, 3);
    assert!(z.konst && z.root.compl);
    let o = factor(&[0], false, 3);
    assert!(o.konst && !o.root.compl);
}

#[test]
fn a_literal_is_a_leaf_without_nodes() {
    let g = factor(&[neg_bit(2)], false, 3);
    assert_eq!(g.num_nodes(), 0);
    assert_eq!(g.root, e(2, true));
    let g = factor(&[p(1)], true, 3);
    assert_eq!(g.root, e(1, true));
}

#[test]
fn a_common_literal_is_factored_out() {
    // ab + ac = a (b + c): the OR of b and c, then the AND with a
    let g = factor(&[p(0) | p(1), p(0) | p(2)], false, 3);
    assert_eq!(g.num_nodes(), 2);
    assert_eq!(g.nodes[0], [e(1, true), e(2, true)]);
    assert_eq!(g.nodes[1], [e(0, false), e(3, true)]);
    assert_eq!(g.root, e(4, false));
    assert_eq!(g.truth(), cover_function(&[p(0) | p(1), p(0) | p(2)], 3));
}

#[test]
fn a_cover_without_a_shared_literal_is_a_tree_of_its_cubes() {
    // ab + cd + ef: no literal twice; one cube, then two cubes
    let cubes = [p(0) | p(1), p(2) | p(3), p(4) | p(5)];
    let g = factor(&cubes, false, 6);
    assert_eq!(g.num_nodes(), 5);
    assert_eq!(g.truth(), cover_function(&cubes, 6));
    assert_eq!(g.nodes[0], [e(0, false), e(1, false)]);
}

#[test]
fn a_product_of_sums_is_found() {
    // (a + b)(c + d) = ac + ad + bc + bd: three nodes, not seven
    let cubes = [p(0) | p(2), p(0) | p(3), p(1) | p(2), p(1) | p(3)];
    let g = factor(&cubes, false, 4);
    assert_eq!(g.num_nodes(), 3);
    assert_eq!(g.truth(), cover_function(&cubes, 4));
}

#[test]
fn the_remainder_is_added_by_an_or() {
    // ab + ac + d
    let cubes = [p(0) | p(1), p(0) | p(2), p(3)];
    let g = factor(&cubes, false, 4);
    assert_eq!(g.num_nodes(), 3);
    assert_eq!(g.truth(), cover_function(&cubes, 4));
    assert!(g.root.compl);
}

#[test]
fn the_complemented_flag_complements_the_function() {
    let cubes = [p(0) | p(1), p(0) | p(2)];
    let g = factor(&cubes, true, 3);
    assert_eq!(g.truth(), !cover_function(&cubes, 3));
}

#[test]
fn graphs_of_every_seventh_function_of_four_variables_keep_the_function() {
    for bits in (0..(1u64 << 16)).step_by(7) {
        let f = Tt::from_u64(4, bits);
        let g = truth_to_graph(&f).unwrap();
        assert_eq!(g.truth(), f, "{bits:#x}");
    }
}

#[test]
fn graphs_of_random_functions_up_to_ten_variables_keep_the_function() {
    let mut s = 0xABCD_EF01_2345_6789u64;
    for n in 5..=10u8 {
        for k in 0..30 {
            let mut f = Tt::zero(n);
            let density = 2 + k % 5;
            for r in 0..(1usize << n) {
                f.set(r, xorshift(&mut s).is_multiple_of(density));
            }
            let g: DecGraph = truth_to_graph(&f).unwrap();
            assert_eq!(g.truth(), f, "n {n} case {k}");
        }
    }
}

#[test]
fn the_smaller_of_function_and_complement_is_factored() {
    // a 6-input OR: the cover of its complement is one cube, five ANDs, root complemented
    let mut f = Tt::zero(6);
    for v in 0..6 {
        f = &f | &Tt::var(6, v);
    }
    let g = truth_to_graph(&f).unwrap();
    assert_eq!(g.num_nodes(), 5);
    assert!(g.root.compl);
}
