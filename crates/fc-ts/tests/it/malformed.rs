//! Malformed input gives diagnostics and never panics.

use fc_ts::Ts;
use proptest::prelude::*;
use sc_aiger::{Aig, AigAnd, AigLatch, Reset, SymKind, Symbol};

fn lit() -> impl Strategy<Value = u32> {
    prop_oneof![0u32..24, Just(u32::MAX), Just(u32::MAX - 1), 0u32..400]
}

fn aig() -> impl Strategy<Value = Aig> {
    (
        prop_oneof![0u32..12, Just(u32::MAX)],
        prop::collection::vec(lit(), 0..4),
        prop::collection::vec((lit(), lit(), 0u8..3), 0..4),
        prop::collection::vec((lit(), lit(), lit()), 0..8),
        (
            prop::collection::vec(lit(), 0..3),
            prop::collection::vec(lit(), 0..3),
            prop::collection::vec(lit(), 0..3),
            prop::collection::vec(prop::collection::vec(lit(), 0..3), 0..3),
            prop::collection::vec(lit(), 0..3),
        ),
        prop::collection::vec((0u8..7, 0u32..6), 0..4),
    )
        .prop_map(
            |(
                max_var,
                inputs,
                latches,
                ands,
                (outputs, bad, constraints, justice, fairness),
                syms,
            )| Aig {
                max_var,
                inputs,
                latches: latches
                    .into_iter()
                    .map(|(lit, next, r)| AigLatch {
                        lit,
                        next,
                        reset: [Reset::Zero, Reset::One, Reset::Uninit][r as usize],
                    })
                    .collect(),
                outputs,
                bad,
                constraints,
                justice,
                fairness,
                ands: ands
                    .into_iter()
                    .map(|(lhs, rhs0, rhs1)| AigAnd { lhs, rhs0, rhs1 })
                    .collect(),
                symbols: syms
                    .into_iter()
                    .map(|(k, pos)| Symbol {
                        kind: [
                            SymKind::Input,
                            SymKind::Latch,
                            SymKind::Output,
                            SymKind::Bad,
                            SymKind::Constraint,
                            SymKind::Justice,
                            SymKind::Fairness,
                        ][k as usize],
                        pos,
                        name: "n".into(),
                    })
                    .collect(),
                comment: None,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4000, rng_seed: proptest::test_runner::RngSeed::Fixed(7), ..ProptestConfig::default() })]

    #[test]
    fn no_panic_and_a_result_that_evaluates(a in aig()) {
        match Ts::from_aig(&a) {
            Ok((ts, _)) => {
                let mut v = Vec::new();
                ts.eval(&vec![false; ts.num_regs() as usize], &vec![false; ts.num_inputs() as usize], &mut v).unwrap();
                prop_assert_eq!(v.len() as u32, ts.num_nodes());
                prop_assert!(ts.safety().iter().all(|l| ts.has_lit(*l)));
                prop_assert!(ts.reg_nexts().iter().all(|l| ts.has_lit(*l)));
                prop_assert!((0..ts.num_justice()).all(|k| ts.justice(k).unwrap().iter().all(|l| ts.has_lit(*l))));
            }
            Err(ds) => {
                prop_assert!(!ds.is_empty() && ds.len() <= 16);
                prop_assert!(ds.iter().all(|d| d.code().as_str().starts_with("FCT")));
            }
        }
    }
}

#[test]
fn each_rule_has_its_code() {
    let code = |a: &Aig| Ts::from_aig(a).unwrap_err()[0].code().as_str().to_owned();
    let and = |lhs, rhs0, rhs1| AigAnd { lhs, rhs0, rhs1 };
    // Odd definition, zero definition, variable above max_var, defined twice.
    let base = Aig {
        max_var: 4,
        ..Aig::default()
    };
    assert_eq!(
        code(&Aig {
            inputs: vec![3],
            ..base.clone()
        }),
        "FCT0002"
    );
    assert_eq!(
        code(&Aig {
            inputs: vec![0],
            ..base.clone()
        }),
        "FCT0002"
    );
    assert_eq!(
        code(&Aig {
            inputs: vec![10],
            ..base.clone()
        }),
        "FCT0002"
    );
    assert_eq!(
        code(&Aig {
            inputs: vec![2, 2],
            ..base.clone()
        }),
        "FCT0002"
    );
    // Used but not defined.
    assert_eq!(
        code(&Aig {
            bad: vec![4],
            ..base.clone()
        }),
        "FCT0003"
    );
    assert_eq!(
        code(&Aig {
            inputs: vec![2],
            ands: vec![and(4, 2, 6)],
            ..base.clone()
        }),
        "FCT0003"
    );
    // A cycle, also a self loop.
    assert_eq!(
        code(&Aig {
            ands: vec![and(2, 4, 4), and(4, 2, 2)],
            ..base.clone()
        }),
        "FCT0004"
    );
    assert_eq!(
        code(&Aig {
            ands: vec![and(2, 2, 2)],
            ..base.clone()
        }),
        "FCT0004"
    );
    // A symbol with no item.
    let sym = Symbol {
        kind: SymKind::Input,
        pos: 0,
        name: "x".into(),
    };
    assert_eq!(
        code(&Aig {
            symbols: vec![sym],
            ..base.clone()
        }),
        "FCT0008"
    );
    // A latch may read itself: that is no cycle.
    let ok = Aig {
        latches: vec![AigLatch {
            lit: 2,
            next: 2,
            reset: Reset::Zero,
        }],
        ..base
    };
    assert!(Ts::from_aig(&ok).is_ok());
}

#[test]
fn a_long_chain_does_not_overflow_the_stack() {
    let n = 200_000u32;
    // A proper deep chain: variable v = v-1 & v-1, listed from the top down.
    let mut ands = Vec::new();
    for v in (2..=n).rev() {
        ands.push(AigAnd {
            lhs: 2 * v,
            rhs0: 2 * (v - 1),
            rhs1: 2 * (v - 1),
        });
    }
    let aig = Aig {
        max_var: n,
        inputs: vec![2],
        bad: vec![2 * n],
        ands,
        ..Aig::default()
    };
    let (ts, _) = Ts::from_aig(&aig).expect("a chain is acyclic");
    assert_eq!(ts.num_ands(), n - 1);
    // The top gate is last in the topological order.
    assert_eq!(ts.safety()[0].node(), ts.num_nodes() - 1);
}
