//! Fused sums (`blast::fuse`): the named tests of the checks in `rules/fuse.rs` with the exact
//! rules, and the long runs that the mutation controls do not repeat. The mutation controls of
//! the builder are in `mutations.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: n terms, w width, m module, b builder"
)]

use crate::rules;

use rules::fuse::*;
use sc_equiv_model::rules::Rules;

#[test]
fn values_equal_the_chain_and_the_arithmetic_to_4_bits_and_random_to_64() {
    check_fused_sums_values(&Rules::exact()).unwrap();
}

#[test]
fn x_rails_equal_the_chain() {
    check_fused_sums_x_rails_match_the_chain(&Rules::exact()).unwrap();
}

#[test]
fn two_valued_result_bits_are_free_inputs_when_x() {
    check_fused_sums_two_valued_free_bits(&Rules::exact()).unwrap();
}

#[test]
fn the_structure_is_the_pinned_one() {
    check_fused_sums_structure_is_pinned(&Rules::exact()).unwrap();
}

#[test]
fn wiring_that_changes_nothing_is_looked_through() {
    check_fused_sums_look_through_wiring(&Rules::exact()).unwrap();
}

#[test]
fn sums_of_which_some_bits_are_read_equal_the_chain() {
    check_fused_sums_of_the_low_bits(&Rules::exact(), 20_000).unwrap();
}

#[test]
fn the_low_bits_of_a_wide_sum_have_the_narrow_circuit() {
    check_low_bits_have_the_narrow_circuit(&Rules::exact()).unwrap();
}

#[test]
fn a_signal_read_outside_the_nodes_ends_a_tree() {
    check_fused_sums_external_readers_end_a_tree(&Rules::exact()).unwrap();
}

#[test]
fn every_input_to_8_bits_for_the_cheap_shapes_and_to_6_for_the_rest() {
    // Every shape is enumerated while its inputs have at most 18 bits (`2^18` patterns): every
    // two-operand shape to 8 bits, the three-operand ones to 6 bits. The larger widths of the
    // others are random (`random_patterns_to_64_bits_for_every_shape`).
    let rules = Rules::exact();
    let (mut exhaustive, mut random) = (0, 0);
    for w in 2..=8 {
        for case in cases(w) {
            if input_bits(&case) <= 18 {
                values_of_case(&case, w, &rules, true, 0).unwrap();
                exhaustive += 1;
            } else {
                values_of_case(&case, w, &rules, false, 300).unwrap();
                random += 1;
            }
        }
    }
    assert!(exhaustive > 100 && random > 10, "{exhaustive} {random}");
}

#[test]
fn an_exact_extension_joins_the_outer_sum_and_a_wrapping_one_does_not() {
    check_fused_extension_joins(&Rules::exact()).unwrap();
}

#[test]
fn z_operands_are_refused_as_in_the_chain() {
    check_fused_sums_z_operands_are_refused(&Rules::exact()).unwrap();
}

#[test]
fn a_deep_chain_of_additions_takes_no_stack() {
    // 20000 additions in a left-deep chain, on a thread with 512 KiB of stack: the walk of the
    // plan is a loop. The value is the wrapping sum.
    use sc_equiv_model::aig::AigBuilder;
    use sc_equiv_model::blast::{Encoding, XLit, comb_fused};
    use sc_equiv_model::ir::{Module, Node, Op, Sig, SigId};
    use std::collections::BTreeMap;
    let r = std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let (n, w) = (20_000usize, 4u32);
            let mut m = Module {
                name: "deep".into(),
                ports: vec![],
                sigs: vec![],
                nodes: vec![],
                regs: vec![],
                latches: vec![],
                clock_gates: vec![],
                insts: vec![],
            };
            let sig = |m: &mut Module| {
                m.sigs.push(Sig {
                    width: w,
                    name: None,
                });
                SigId(u32::try_from(m.sigs.len() - 1).unwrap())
            };
            let ins: Vec<SigId> = (0..n).map(|_| sig(&mut m)).collect();
            let mut acc = ins[0];
            for s in &ins[1..] {
                let out = sig(&mut m);
                m.nodes.push(Node {
                    op: Op::Add,
                    args: vec![acc, *s],
                    out,
                });
                acc = out;
            }
            let mut b = AigBuilder::new();
            let mut inputs = BTreeMap::new();
            for (k, s) in ins.iter().enumerate() {
                let bits: Vec<XLit> = (0..w)
                    .map(|i| XLit::defined(b.input(format!("i{k}_{i}"))))
                    .collect();
                inputs.insert(*s, bits);
            }
            let r = comb_fused(&m, Encoding::Two, &Rules::exact(), &mut b, &inputs, &[]).unwrap();
            // Only the result is made: every other sum is inside the tree.
            assert_eq!(r.sigs.len(), n + 1);
            let out: Vec<_> = r.sigs[&acc].iter().map(|x| x.v).collect();
            let aig = b.finish().unwrap();
            // All inputs 1: the sum is n modulo 16.
            let v = simulate(&aig, &mut |_| u64::MAX);
            lane(&v, &out, 0)
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(r, 20_000 % 16);
}

#[test]
fn random_patterns_to_64_bits_for_every_shape() {
    let rules = Rules::exact();
    for w in [9, 12, 17, 24, 31, 32, 33, 40, 48, 63, 64] {
        for case in cases(w) {
            values_of_case(&case, w, &rules, false, 100).unwrap();
        }
    }
}

#[test]
fn fusing_off_is_the_chain() {
    // With the switch off a three-term sum is two adders: a different circuit, the same value.
    let all = cases(8);
    let case = all.iter().find(|c| c.name == "a+b+c").unwrap();
    let on = fingerprint(&build(
        case,
        &Rules::exact(),
        sc_equiv_model::blast::Encoding::Two,
        false,
    ));
    let off = fingerprint(&build(
        case,
        &Rules::exact().with_fuse_sums(false),
        sc_equiv_model::blast::Encoding::Two,
        false,
    ));
    assert_ne!(on, off);
    values_of_case(case, 8, &Rules::exact().with_fuse_sums(false), false, 200).unwrap();
}
