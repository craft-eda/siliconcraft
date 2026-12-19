//! The certificate reader on hand-written witnesses.

use std::fmt::Write as _;

use sc_word_inv::{Invariant, Node, build, from_certificate};

use crate::designs::CHAIN;
use crate::harness::{read, spec};

/// The model of the chain and the literal of each of its registers in the written file.
fn model() -> (sc_word_inv::InvModel, Vec<u32>) {
    let ir = read(CHAIN);
    let m =
        build(&ir, &spec("chain", "clk", "rst", false, "ok")).unwrap_or_else(|d| panic!("{d:#?}"));
    let file = sc_equiv_word::model::aig::file_vars(&m.aig);
    let lits = ["a", "b", "c"]
        .iter()
        .map(|n| {
            let reg = m
                .layout
                .regs
                .iter()
                .position(|r| r.name == *n)
                .unwrap_or(99);
            let (var, _) = m
                .latches
                .iter()
                .find(|(_, b)| b.reg == reg)
                .unwrap_or_else(|| panic!("no latch for {n}"));
            u32::try_from(file[*var as usize]).unwrap_or(0) * 2
        })
        .collect();
    (m, lits)
}

/// A witness of `latches` latches whose bads are the given literals, mapped to `model` literals.
fn witness(latches: u32, inputs: u32, bads: &[u32], map: &[(u32, u32)]) -> String {
    let mut t = format!(
        "aag {} {inputs} {latches} 0 0 {}\n",
        inputs + latches,
        bads.len()
    );
    for i in 0..inputs {
        let _ = writeln!(t, "{}", 2 * (1 + i));
    }
    for j in 0..latches {
        let l = 2 * (1 + inputs + j);
        let _ = writeln!(t, "{l} {l}");
    }
    for b in bads {
        let _ = writeln!(t, "{b}");
    }
    let _ = writeln!(t, "c\nMAPPING {}", map.len());
    for (w, m) in map {
        let _ = writeln!(t, "{w} {m}");
    }
    t
}

#[test]
fn lemmas_over_mapped_latches_become_bits_of_the_state() {
    let (m, lits) = model();
    // Three witness latches (literals 2, 4, 6) for a, b, c, in the order c, a, b; the bads are
    // the latches, so the lemmas are `!c`, `!a`, `!b`.
    let map = [(2, lits[2]), (4, lits[0]), (6, lits[1])];
    let inv = from_certificate(&m, witness(3, 0, &[2, 4, 6], &map).as_bytes())
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let reg = |n: &str| m.layout.regs.iter().position(|r| r.name == n).unwrap_or(99);
    let bit = |n: &str| {
        inv.nodes
            .iter()
            .position(|x| matches!(x, Node::Bit(b) if b.reg == reg(n) && b.bit == 0))
            .unwrap_or_else(|| panic!("no node for {n}"))
    };
    let Invariant { roots, .. } = &inv;
    assert_eq!(inv.bits(), 3);
    assert_eq!(inv.gates(), 0);
    let neg = |n: &str| u32::try_from(2 * bit(n) + 1).unwrap_or(0);
    assert_eq!(roots, &vec![neg("c"), neg("a"), neg("b")]);
}

#[test]
fn a_lemma_that_reads_an_auxiliary_latch_is_refused() {
    let (m, lits) = model();
    // Latch 3 (literal 8) has no partner in the model.
    let map = [(2, lits[0]), (4, lits[1]), (6, lits[2])];
    let e = from_certificate(&m, witness(4, 0, &[8], &map).as_bytes()).unwrap_err();
    assert_eq!(e[0].code().as_str(), "WIV0004");
    assert!(e[0].message.contains("auxiliary latch"), "{e:#?}");
}

#[test]
fn a_lemma_that_reads_an_input_is_closed_over_its_values() {
    let (m, lits) = model();
    // The bad is `a & input`: the lemma is `!(a & i)`, for the input 0 of the witness. For all
    // values of the input it is `!a`: the circuit has one state bit and two copies of the gate.
    let map = [(4, lits[0]), (6, lits[1]), (8, lits[2])];
    let mut t = witness(3, 1, &[10], &map);
    t = t.replacen("aag 4 1 3 0 0 1", "aag 5 1 3 0 1 1", 1);
    t = t.replacen("\n10\nc\n", "\n10\n10 2 4\nc\n", 1);
    let inv = from_certificate(&m, t.as_bytes()).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(inv.bits(), 1);
    assert_eq!(inv.gates(), 2);
    assert_eq!(inv.roots.len(), 2);
    assert!(!inv.nodes.iter().any(|n| matches!(n, Node::Input(_))));
}

#[test]
fn the_first_latch_reads_as_zero() {
    let (m, lits) = model();
    let first = u32::try_from(sc_equiv_word::model::aig::file_vars(&m.aig)[m.first as usize])
        .unwrap_or(0)
        * 2;
    let map = [(2, first), (4, lits[0])];
    // The lemma is the `first` latch: it holds in no state of the Lean side (the invariant
    // claims `!first`, which is true), so the root is the negation of a constant false.
    let inv = from_certificate(&m, witness(2, 0, &[2], &map).as_bytes())
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(inv.roots, vec![1]);
    assert_eq!(inv.bits(), 0);
}

#[test]
fn a_model_without_the_reset_port_is_refused() {
    let ir = read(CHAIN);
    let e = build(&ir, &spec("chain", "clk", "nope", false, "ok")).unwrap_err();
    assert_eq!(e[0].code().as_str(), "WIV0001");
    let e = build(&ir, &spec("chain", "clk", "rst", false, "nope")).unwrap_err();
    assert_eq!(e[0].code().as_str(), "WIV0001");
}
