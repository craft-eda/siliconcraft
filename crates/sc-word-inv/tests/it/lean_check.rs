//! The Lean side with invariants written by hand: Lean accepts the right one and rejects the
//! ones with a clause dropped. These tests need `lake` and `lean`, not rIC3.

use sc_word_inv::lean::theorems;
use sc_word_inv::{InvModel, Invariant, Node, StateBit, build};
use sc_word_lean::export;

use crate::designs::{CHAIN, COUNTER};
use crate::harness::{package, read, spec};

/// The invariant `!a && !b && !c` of the chain, as a circuit of bit nodes.
fn chain_invariant(m: &InvModel) -> Invariant {
    let bit = |name: &str| {
        let reg = m
            .layout
            .regs
            .iter()
            .position(|r| r.name == name)
            .unwrap_or_else(|| panic!("no register {name}"));
        Node::Bit(StateBit { reg, bit: 0 })
    };
    Invariant {
        nodes: vec![Node::False, bit("a"), bit("b"), bit("c")],
        // The negations of the three bits.
        roots: vec![3, 5, 7],
    }
}

/// The name of the theorem that holds the first error of `output` in `text`.
fn failed_theorem(text: &str, output: &str) -> String {
    let line: usize = output
        .lines()
        .find_map(|l| {
            let rest = l.split_once(".lean:")?.1;
            let (n, tail) = rest.split_once(':')?;
            tail.contains("error").then(|| n.parse().ok())?
        })
        .unwrap_or_else(|| panic!("no error line in:\n{output}"));
    text.lines()
        .take(line)
        .filter_map(|l| l.strip_prefix("theorem "))
        .last()
        .and_then(|l| l.split_whitespace().next())
        .unwrap_or("?")
        .to_owned()
}

fn run(design: &str, inv: impl Fn(&InvModel) -> Invariant, name: &str) -> (bool, String, String) {
    let ir = read(design);
    let m =
        build(&ir, &spec("chain", "clk", "rst", false, "ok")).unwrap_or_else(|d| panic!("{d:#?}"));
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let pkg = package(dir.path());
    let text = format!(
        "{}{}",
        export(&ir, "chain").unwrap_or_else(|d| panic!("{d:#?}")),
        theorems(&m, &inv(&m))
    );
    let f = dir.path().join(format!("{name}.lean"));
    std::fs::write(&f, &text).unwrap_or_else(|e| panic!("{e}"));
    let c = pkg.check(&f).unwrap_or_else(|d| panic!("{d:#?}"));
    (c.accepted, text, c.output)
}

#[test]
fn lean_accepts_the_invariant_of_the_chain() {
    let (ok, _, out) = run(CHAIN, chain_invariant, "ok");
    assert!(ok, "{out}");
}

#[test]
fn lean_rejects_the_invariant_of_the_chain_with_a_clause_dropped() {
    // Without `!a` or `!b` the rest is not inductive; without `!c` it does not imply the
    // property. Each mutant fails the theorem that names what the clause was for.
    for (drop, theorem) in [(0, "inv_ind"), (1, "inv_ind"), (2, "inv_safe")] {
        let (ok, text, out) = run(
            CHAIN,
            |m| {
                let mut i = chain_invariant(m);
                i.roots.remove(drop);
                i
            },
            &format!("drop{drop}"),
        );
        assert!(!ok, "dropping clause {drop} was accepted");
        assert_eq!(
            failed_theorem(&text, &out),
            theorem,
            "dropping clause {drop}:\n{out}"
        );
    }
}

#[test]
fn lean_rejects_an_invariant_that_the_reset_does_not_establish() {
    // `!a && !b && c` is inductive on its own for `c`, but the reset clears `c`: the base fails.
    let (ok, text, out) = run(
        CHAIN,
        |m| {
            let mut i = chain_invariant(m);
            i.roots = vec![3, 5, 6];
            i
        },
        "base",
    );
    assert!(!ok);
    assert_eq!(failed_theorem(&text, &out), "inv_base", "{out}");
}

#[test]
fn the_counter_names_one_register_of_four_bits() {
    let ir = read(COUNTER);
    let m = build(&ir, &spec("counter", "clk", "rst", false, "ok"))
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(m.layout.regs.len(), 1);
    assert_eq!(m.layout.regs[0].path, "q_3_0");
    assert_eq!(m.latches.len(), 4);
    assert_eq!(m.aig.bads().len(), 1);
}
