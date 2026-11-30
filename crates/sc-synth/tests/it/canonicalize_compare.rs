//! The decoder groups of the canonicalization and their lowering (issue #1618, rule 10): the
//! groups that `sc_word::decoder_groups` finds and the shared predecoders of the stage `lower`.
//!
//! The rules 6, 10, 11 and 12 of the pass `canonicalize` itself are text cases under
//! `tests/passes/canonicalize/` (`tests/passes.rs`). What stays here is no pass: the analysis of
//! the groups and the lowering, whose gate counts and fault hook (`DecoderFault`) text cannot say.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, c are operands, w a width, k a constant"
)]

use sc_synth::lower::check::self_check;
use sc_synth::{DecoderFault, LowerOpts, lower};
use sc_word::{Pred, ValueId, WordIr, decoder_groups};

use crate::common::fixture::{libs, match_lib};
use crate::common::word_oracle::B;

type Build<'a> = &'a dyn Fn(&mut B, u32) -> Vec<ValueId>;

fn module(w: u32, build: Build<'_>) -> B {
    let mut b = B::new();
    let outs = build(&mut b, w);
    for (i, v) in outs.iter().enumerate() {
        b.out(&format!("o{i}"), *v);
    }
    b
}

fn eqs(b: &mut B, w: u32, ks: &[u64]) -> Vec<ValueId> {
    let x = b.input("x", w);
    ks.iter()
        .map(|k| {
            let c = b.k(w, *k);
            b.cmp(Pred::Eq, x, c)
        })
        .collect()
}

fn groups(ir: &WordIr) -> Vec<sc_word::DecoderGroup> {
    decoder_groups(ir, &ir.ops_of(ir.modules()[0]))
}

#[test]
fn a_full_decoder_and_a_sparse_group_share_their_predecoders() {
    let full = module(4, &|b, w| eqs(b, w, &(0..16).collect::<Vec<_>>()));
    let g = groups(&full.ir);
    assert_eq!(g.len(), 1);
    assert!(g[0].shared(), "{:?}", g[0].split);
    let sparse = module(8, &|b, w| eqs(b, w, &[0x12, 0x13, 0x22]));
    let g = groups(&sparse.ir);
    assert_eq!(g.len(), 1);
    assert!(g[0].shared(), "{:?}", g[0].split);
}

#[test]
fn a_single_eq_values_apart_and_a_cheaper_plain_form_are_left_plain() {
    let one = module(4, &|b, w| eqs(b, w, &[3]));
    assert_eq!(groups(&one.ir).len(), 0);
    let apart = module(4, &|b, _| {
        let (x, y) = (b.input("x", 4), b.input("y", 4));
        let (c1, c2) = (b.k(4, 1), b.k(4, 2));
        vec![b.cmp(Pred::Eq, x, c1), b.cmp(Pred::Eq, y, c2)]
    });
    assert_eq!(groups(&apart.ir).len(), 0);
    // Two constants of two bits: the plain form has 2 gates, any split has as many.
    let small = module(2, &|b, w| eqs(b, w, &[1, 2]));
    let g = groups(&small.ir);
    assert_eq!(g.len(), 1);
    assert!(!g[0].shared());
}

fn lowered_nodes(ir: &WordIr, sharing: bool, fault: Option<DecoderFault>) -> (u32, bool) {
    let mut opts = LowerOpts::default();
    opts.datapath.decoder_sharing = sharing;
    opts.decoder_fault = fault;
    let l = lower(ir, libs(), match_lib(), &opts).unwrap();
    let found = self_check(ir, &l, 8, 7).unwrap();
    (l.bit.node_count(), found.is_empty())
}

#[test]
fn the_shared_predecoders_make_fewer_gates_and_the_same_function() {
    for (w, ks) in [
        (4u32, (0..16).collect::<Vec<u64>>()),
        (8, vec![0x12, 0x13, 0x22]),
    ] {
        let b = module(w, &|b, w| eqs(b, w, &ks));
        let (plain, ok_plain) = lowered_nodes(&b.ir, false, None);
        let (shared, ok_shared) = lowered_nodes(&b.ir, true, None);
        assert!(ok_plain && ok_shared);
        // The hash of the lowering already shares the balanced trees of a full decoder, so the
        // gain is where the plain trees pair other bits (the sparse group).
        assert!(shared <= plain, "width {w}: {shared} against {plain}");
        if w == 8 {
            assert!(shared < plain, "width {w}: {shared} against {plain}");
        }
    }
}

#[test]
fn a_fault_in_a_field_term_is_found_by_the_self_check() {
    let b = module(4, &|b, w| eqs(b, w, &(0..16).collect::<Vec<_>>()));
    for f in [DecoderFault::Polarity, DecoderFault::SharedTerm] {
        let (_, ok) = lowered_nodes(&b.ir, true, Some(f));
        assert!(!ok, "{f:?} was not found");
    }
}
