//! The replay on small netlists and traces with known answers.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    reason = "test code"
)]

use sc_replay::NetClass;

use crate::common::{at, design, net, run, vcd};

/// The counts of the cells are on by default: the replay of a design of a million cells with them
/// fits the default memory and costs at most 3 times the nets alone at 8 threads (the design page
/// has the measure).
#[test]
fn the_default_parameters_count_the_cells_within_the_default_memory() {
    let p = sc_replay::Params::new("tb/dut", "clk");
    assert!(p.counts);
    assert_eq!(p.memory, 1 << 30);
    assert_eq!(p.words, None);
}

const AND2: &str = "module top(input clk, input a, input b, output y);\n\
    sky130_fd_sc_hd__and2_1 u (.A(a), .B(b), .X(y));\nendmodule\n";

/// Two inputs that move in opposite directions in every cycle leave an AND2 still; two that move
/// the same way move it in every cycle. The two cases have the same per-net densities, which is
/// what probabilistic propagation sees.
#[test]
fn an_and2_with_opposite_and_with_equal_toggles() {
    let snap = design(AND2);
    let a: &[u8] = &[0, 1, 0, 1, 0, 1];
    let nb: &[u8] = &[1, 0, 1, 0, 1, 0];
    let r = run(&snap, &vcd(&[("a", a), ("b", nb)]), None);
    assert_eq!(r.cycles, 6);
    let y = net(&snap, &r, "y").unwrap();
    assert_eq!((y.toggles, y.ones), (0, 0));
    assert_eq!(net(&snap, &r, "a").unwrap().toggles, 5);
    assert_eq!(net(&snap, &r, "b").unwrap().toggles, 5);
    let r = run(&snap, &vcd(&[("a", a), ("b", a)]), None);
    let y = net(&snap, &r, "y").unwrap();
    assert_eq!((y.toggles, y.ones, y.last), (5, 3, true));
}

/// `y = a xor (not a)` is 1 in every cycle, whatever `a` does: no toggle and every cycle at 1.
#[test]
fn an_xor_with_a_reconvergent_input_is_constant() {
    let snap = design(
        "module top(input clk, input a, output y);\nwire n;\n\
         sky130_fd_sc_hd__inv_1 i (.A(a), .Y(n));\n\
         sky130_fd_sc_hd__xor2_1 x (.A(a), .B(n), .X(y));\nendmodule\n",
    );
    let r = run(&snap, &vcd(&[("a", &[0, 1, 1, 0, 1, 0, 0, 1])]), None);
    let y = net(&snap, &r, "y").unwrap();
    assert_eq!((y.toggles, y.ones), (0, 8));
    let n = net(&snap, &r, "n").unwrap();
    assert_eq!((n.toggles, n.ones), (5, 4));
}

/// A toggle between the last cycle of a block and the first of the next is counted once: 130
/// cycles in blocks of 64.
#[test]
fn a_toggle_across_a_block_boundary_is_counted() {
    let snap = design(
        "module top(input clk, input a, output y);\n\
         sky130_fd_sc_hd__buf_1 b (.A(a), .X(y));\nendmodule\n",
    );
    // Toggles every cycle; then one change at the boundary only.
    let alt: Vec<u8> = (0..130).map(|k| u8::try_from(k % 2).unwrap()).collect();
    let r = run(&snap, &vcd(&[("a", &alt)]), Some(1));
    let y = net(&snap, &r, "y").unwrap();
    assert_eq!((y.toggles, y.ones), (129, 65));
    let step: Vec<u8> = (0..130).map(|k| u8::from(k >= 64)).collect();
    let r = run(&snap, &vcd(&[("a", &step)]), Some(1));
    let y = net(&snap, &r, "y").unwrap();
    assert_eq!((y.toggles, y.ones, y.last), (1, 66, true));
}

/// The counts do not depend on the threads or on the words per block.
#[test]
fn the_counts_are_the_same_at_any_thread_count_and_for_any_block_size() {
    let snap = design(AND2);
    let mut x = 0x9E37_79B9_7F4A_7C15_u64;
    let mut bits = |n: usize| -> Vec<u8> {
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                u8::try_from(x & 1).unwrap()
            })
            .collect()
    };
    let (a, b) = (bits(1000), bits(1000));
    let text = vcd(&[("a", &a), ("b", &b)]);
    let mut seen = Vec::new();
    for (threads, words) in [(1, 1), (1, 16), (8, 1), (8, 16), (8, 3)] {
        let r = at(threads, || run(&snap, &text, Some(words)));
        let y = net(&snap, &r, "y").unwrap();
        seen.push((y.toggles, y.ones, y.last));
        assert_eq!(r.cycles, 1000);
    }
    assert!(seen.iter().all(|s| *s == seen[0]), "{seen:?}");
    let expect_toggles = a
        .iter()
        .zip(&b)
        .map(|(a, b)| a & b)
        .collect::<Vec<_>>()
        .windows(2)
        .filter(|w| w[0] != w[1])
        .count() as u64;
    assert_eq!(seen[0].0, expect_toggles);
}

/// A matched flop takes its value from the trace; a flop the trace has no register for, the net
/// it drives and what reads them are classes of their own; the clock network is not simulated.
#[test]
fn the_nets_of_a_netlist_end_in_the_classes_that_name_why() {
    let snap = design(
        "module top(input clk, input d, output y, output z, output w);\n\
         wire q, qm, qn;\n\
         sky130_fd_sc_hd__dfxtp_1 q_reg (.CLK(clk), .D(d), .Q(q));\n\
         sky130_fd_sc_hd__dfxtp_1 missing_reg (.CLK(clk), .D(d), .Q(qm));\n\
         sky130_fd_sc_hd__inv_1 i (.A(q), .Y(y));\n\
         sky130_fd_sc_hd__and2_1 g (.A(q), .B(qm), .X(z));\n\
         sky130_fd_sc_hd__clkbuf_1 cb (.A(clk), .X(w));\nendmodule\n",
    );
    let r = run(
        &snap,
        &vcd(&[("d", &[0, 1, 1, 0]), ("q", &[0, 0, 1, 1])]),
        None,
    );
    let class = |n: &str| {
        let nl = sc_replay::Netlist::new(&snap.design).unwrap();
        let p = (0..nl.nets.len()).find(|&p| nl.net_name(p) == n).unwrap();
        r.plan.class[p]
    };
    assert_eq!(class("q"), NetClass::Simulated);
    assert_eq!(class("y"), NetClass::Simulated);
    assert_eq!(class("d"), NetClass::Simulated);
    assert_eq!(class("qm"), NetClass::UnmatchedRegister);
    assert_eq!(class("z"), NetClass::Propagated);
    assert_eq!(class("clk"), NetClass::Clock);
    assert_eq!(class("w"), NetClass::Clock);
    let q = net(&snap, &r, "q").unwrap();
    assert_eq!((q.toggles, q.ones), (1, 2));
    assert_eq!(net(&snap, &r, "y").unwrap().ones, 2);
    assert!(net(&snap, &r, "z").is_none());
    // Every net is in one class and the counts add up.
    let total: u64 = r.plan.folds.iter().map(|f| f.count).sum();
    assert_eq!(total, r.plan.class.len() as u64);
}
