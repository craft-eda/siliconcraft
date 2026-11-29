//! The XAG: hashing on creation, order, cleanup, XOR recovery, AIGER and simulation.

use std::collections::BTreeMap;

use sc_aiger::{Aig, Format};
use sc_logic::parity::raw_inputs;
use sc_logic::{Kind, LocalLit, Prices, Xag, from_aig, isomorphic};

/// The value of every output of `aig` for the input row `row` (input `i` is bit `i`), by the
/// definition, sharing nothing with the network code.
fn val(l: u32, row: u64, aig: &Aig, defs: &BTreeMap<u32, (u32, u32)>) -> bool {
    let v = l >> 1;
    let b = if v == 0 {
        false
    } else if let Some(i) = aig.inputs.iter().position(|&x| x >> 1 == v) {
        (row >> i) & 1 == 1
    } else {
        let (a, b) = defs[&v];
        val(a, row, aig, defs) & val(b, row, aig, defs)
    };
    b ^ (l & 1 == 1)
}

fn eval_aig(aig: &Aig, row: u64) -> Vec<bool> {
    let defs: BTreeMap<u32, (u32, u32)> = aig
        .ands
        .iter()
        .map(|g| (g.lhs >> 1, (g.rhs0, g.rhs1)))
        .collect();
    aig.outputs
        .iter()
        .map(|&o| val(o, row, aig, &defs))
        .collect()
}

/// Every input row packed as words, for `n` inputs.
fn all_rows(n: u32) -> Vec<Vec<u64>> {
    let words = ((1usize << n) / 64).max(1);
    (0..n)
        .map(|i| {
            (0..words)
                .map(|w| {
                    (0..64u64)
                        .map(|b| {
                            let r = (w as u64) * 64 + b;
                            u64::from((r >> i) & 1 == 1) << b
                        })
                        .fold(0, |a, x| a | x)
                })
                .collect()
        })
        .collect()
}

fn same_function(x: &Xag, aig: &Aig) {
    let n = x.num_inputs();
    let sim = x.simulate(&all_rows(n));
    for row in 0..(1u64 << n) {
        let want = eval_aig(aig, row);
        for (k, w) in want.iter().enumerate() {
            let got = (sim[k][(row / 64) as usize] >> (row % 64)) & 1 == 1;
            assert_eq!(got, *w, "output {k} row {row}");
        }
    }
}

#[test]
fn a_gate_is_made_once_in_any_operand_order_and_polarity() {
    let mut x = Xag::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let g = x.and(a, b);
    assert_eq!(x.and(b, a), g);
    assert_eq!(x.num_gates(), 1);
    let h = x.xor(a, c);
    assert_eq!(x.xor(c, a), h);
    assert_eq!(x.xor(a.not(), c), h.not());
    assert_eq!(x.xor(a.not(), c.not()), h);
    assert_eq!(x.num_gates(), 2);
    // The same operands in another tag are another gate.
    let t = x.and_tagged(a, b, 7);
    assert_ne!(t, g);
    assert_eq!(x.and_tagged(b, a, 7), t);
    assert_eq!(x.num_gates(), 3);
}

#[test]
fn ids_are_dense_and_every_gate_reads_lower_nodes() {
    for (_, aig) in raw_inputs() {
        let x = from_aig(&aig).unwrap();
        assert_eq!(x.num_nodes(), 1 + x.num_inputs() + x.num_gates());
        let first = 1 + x.num_inputs();
        for (k, (n, g)) in x.gates().enumerate() {
            assert_eq!(n, first + u32::try_from(k).unwrap_or_default());
            for l in g.fanins {
                assert!(l.node() < n, "gate {n} reads {}", l.node());
            }
            assert!(g.fanins[0] <= g.fanins[1]);
            if g.kind == Kind::Xor {
                assert!(!g.fanins[0].is_compl() && !g.fanins[1].is_compl());
            }
        }
    }
}

#[test]
fn reading_hashes_and_keeps_the_function() {
    for (name, aig) in raw_inputs() {
        let x = from_aig(&aig).unwrap();
        same_function(&x, &aig);
        // The raw input has gates to merge or to drop, except nothing: it is smaller.
        assert!(
            (x.num_gates() as usize) < aig.ands.len(),
            "{name}: {} gates of {}",
            x.num_gates(),
            aig.ands.len()
        );
    }
}

#[test]
fn the_same_calls_give_the_same_network() {
    for (_, aig) in raw_inputs() {
        let (a, b) = (from_aig(&aig).unwrap(), from_aig(&aig).unwrap());
        assert_eq!(a.to_aig(), b.to_aig());
        assert!(isomorphic(&a, &b));
    }
}

#[test]
fn aiger_round_trips_in_both_forms() {
    for (name, aig) in raw_inputs() {
        let x = from_aig(&aig).unwrap();
        let out = x.to_aig();
        same_function(&x, &out);
        for f in [Format::Ascii, Format::Binary] {
            let bytes = sc_aiger::write(&out, f).unwrap();
            let back = sc_aiger::read(&bytes, name.as_str()).unwrap();
            assert_eq!(back, out, "{name}");
            assert!(isomorphic(
                &from_aig(&back).unwrap(),
                &from_aig(&out).unwrap()
            ));
        }
    }
}

#[test]
fn a_file_with_a_latch_or_an_undefined_variable_is_refused() {
    let mut aig = raw_inputs().remove(0).1;
    aig.latches.push(sc_aiger::AigLatch {
        lit: 100,
        next: 0,
        reset: sc_aiger::Reset::Zero,
    });
    assert!(from_aig(&aig).unwrap_err().0.contains("latches"));
    let mut aig = raw_inputs().remove(0).1;
    aig.outputs.push(2 * 90);
    assert!(from_aig(&aig).unwrap_err().0.contains("not defined"));
}

#[test]
fn a_loop_is_refused_and_a_deep_shared_dag_is_read() {
    use sc_aiger::AigAnd;
    // Variables 3 and 4 read each other.
    let looped = Aig {
        max_var: 4,
        inputs: vec![2, 4],
        outputs: vec![6],
        ands: vec![
            AigAnd {
                lhs: 6,
                rhs0: 8,
                rhs1: 2,
            },
            AigAnd {
                lhs: 8,
                rhs0: 6,
                rhs1: 4,
            },
        ],
        ..Aig::default()
    };
    assert!(from_aig(&looped).unwrap_err().0.contains("loop"));
    // g[k] = g[k-1] & !g[k-2]: every gate is read by the next two, so a walk that stacks an
    // operand once for each reader would outgrow the number of gates.
    let n = 60u32;
    let mut ands = Vec::new();
    let (mut p, mut q) = (2u32, 4u32);
    for k in 0..n {
        let lhs = 2 * (3 + k);
        ands.push(AigAnd {
            lhs,
            rhs0: p.max(q ^ 1),
            rhs1: p.min(q ^ 1),
        });
        (q, p) = (p, lhs);
    }
    let dag = Aig {
        max_var: 2 + n,
        inputs: vec![2, 4],
        outputs: vec![p],
        ands,
        ..Aig::default()
    };
    let x = from_aig(&dag).unwrap();
    assert_eq!(x.num_gates(), n);
}

#[test]
fn cleanup_drops_what_no_output_reads() {
    let mut x = Xag::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let g = x.and(a, b);
    let _dead = x.xor(g, c);
    x.add_output(g);
    assert_eq!(x.num_gates(), 2);
    let y = x.cleanup_dangling();
    assert_eq!(y.num_gates(), 1);
    assert_eq!(y.outputs().len(), 1);
    assert!(isomorphic(&x, &y));
}

/// `!(a & b) & !(!a & !b)`, with the inner ANDs read by `extra` more outputs.
fn shape(shared: [bool; 2]) -> Xag {
    let mut x = Xag::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let p = x.and(a, b);
    let q = x.and(a.not(), b.not());
    let top = x.and(p.not(), q.not());
    x.add_output(top);
    if shared[0] {
        x.add_output(p);
    }
    if shared[1] {
        x.add_output(q);
    }
    x
}

#[test]
fn an_xor_shape_with_private_children_becomes_one_xor() {
    let x = shape([false, false]);
    assert_eq!(x.num_gates(), 3);
    let y = x.recover_xors(Prices::unit());
    assert_eq!(y.num_gates(), 1);
    assert_eq!(y.gate(y.outputs()[0].node()).unwrap().kind, Kind::Xor);
    assert_eq!(
        y.simulate(&all_rows(2)),
        x.simulate(&all_rows(2)),
        "the function is kept"
    );
}

#[test]
fn a_shared_child_stays_and_the_price_decides() {
    // One shared child: XOR + AND is 2 gates against 3.
    let x = shape([true, false]);
    let y = x.recover_xors(Prices::unit());
    assert_eq!(y.num_gates(), 2);
    assert_eq!(y.simulate(&all_rows(2)), x.simulate(&all_rows(2)));
    // Both shared: the XOR would add a gate (3 gates before, 3 after, no gain): left alone.
    let x = shape([true, true]);
    let y = x.recover_xors(Prices::unit());
    assert_eq!(y.num_gates(), 3);
    assert!(y.gates().all(|(_, g)| g.kind == Kind::And));
    // An XOR that costs more than the three ANDs it frees is not made.
    let x = shape([false, false]);
    let dear = Prices {
        and2: 1.0,
        xor2: 4.0,
    };
    assert_eq!(x.recover_xors(dear).num_gates(), 3);
    let cheap = Prices {
        and2: 1.0,
        xor2: 2.5,
    };
    assert_eq!(x.recover_xors(cheap).num_gates(), 1);
}

#[test]
fn the_xnor_form_and_complemented_operands_are_found() {
    // !(a & !b) & !(!a & b) is a XNOR b.
    let mut x = Xag::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let p = x.and(a, b.not());
    let q = x.and(a.not(), b);
    let top = x.and(p.not(), q.not());
    x.add_output(top);
    x.add_output(top.not());
    let y = x.recover_xors(Prices::unit());
    assert_eq!(y.num_gates(), 1);
    assert_eq!(y.simulate(&all_rows(2)), x.simulate(&all_rows(2)));
}

#[test]
fn a_shape_in_another_tag_than_its_children_is_left() {
    let mut x = Xag::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let p = x.and_tagged(a, b, 1);
    let q = x.and_tagged(a.not(), b.not(), 1);
    let top = x.and_tagged(p.not(), q.not(), 2);
    x.add_output(top);
    // The children are private but in another tag, so only the top is freed: one XOR for the
    // top and the two children stay counted as shared by the rule, which is a gain of
    // and2 * 1 - xor2 = 0: left.
    assert_eq!(x.recover_xors(Prices::unit()).num_gates(), 3);
}

#[test]
fn recovery_after_a_round_trip_through_and_only_aiger() {
    for (_, aig) in raw_inputs() {
        let x = from_aig(&aig).unwrap().recover_xors(Prices::unit());
        let back = from_aig(&x.to_aig()).unwrap();
        let again = back.recover_xors(Prices::unit());
        assert!(again.num_gates() <= back.num_gates());
        assert_eq!(
            again.simulate(&all_rows(again.num_inputs())),
            x.simulate(&all_rows(x.num_inputs()))
        );
    }
}

#[test]
fn isomorphism_sees_polarity_kind_and_inputs() {
    let build = |kind: Kind, out_compl: bool, swap: bool| {
        let mut x = Xag::new(2);
        let (a, b) = if swap {
            (x.input(1), x.input(0))
        } else {
            (x.input(0), x.input(1))
        };
        let g = match kind {
            Kind::And => x.and(a, b.not()),
            Kind::Xor => x.xor(a, b.not()),
        };
        x.add_output(g.not_if(out_compl));
        x
    };
    let base = build(Kind::And, false, false);
    assert!(isomorphic(&base, &build(Kind::And, false, false)));
    assert!(
        !isomorphic(&base, &build(Kind::And, true, false)),
        "polarity"
    );
    assert!(!isomorphic(&base, &build(Kind::Xor, false, false)), "kind");
    assert!(!isomorphic(&base, &build(Kind::And, false, true)), "inputs");
}

#[test]
fn two_level_identities_find_gates_the_one_level_fold_misses() {
    let mut plain = Xag::new(2);
    let mut deep = Xag::new(2).with_two_level(true);
    for x in [&mut plain, &mut deep] {
        let (a, b) = (x.input(0), x.input(1));
        let g = x.and(a, b);
        let h = x.and(g, a);
        x.add_output(h);
    }
    assert_eq!(plain.num_gates(), 2);
    assert_eq!(deep.num_gates(), 1);
    assert_eq!(deep.outputs()[0], LocalLit::new(3, false));
}

#[test]
fn an_xor_gate_is_written_as_three_ands_with_its_function() {
    let mut x = Xag::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let p = x.xor(a, b.not());
    let q = x.and(p, c);
    let r = x.xor(q, c);
    x.add_output(p);
    x.add_output(r.not());
    let aig = x.to_aig();
    assert_eq!(aig.ands.len(), 3 + 1 + 3);
    same_function(&x, &aig);
    for f in [Format::Ascii, Format::Binary] {
        let bytes = sc_aiger::write(&aig, f).unwrap();
        assert_eq!(sc_aiger::read(&bytes, "x").unwrap(), aig);
    }
}
