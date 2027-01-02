//! J2: the job model on plain arrays against the test network `IncAig`.
//!
//! `abc_read_order(a)` is `from_aig(a).to_aig()` (`aig_of` of the test network), byte for byte
//! (the written AIGER), and `aig_of` is a fixed point of the read order, on the parity inputs,
//! the fixtures and generated jobs.
//! Faults: `x & !x` not folded (`ReadFaults`), operands swapped and no rehash (`Faults`).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers on small fixed inputs"
)]

use craft_aiger::{Aig, AigAnd, Format};
use craft_logic::parity::{
    balance_inputs, dc2_inputs, equivalent, raw_inputs, refactor_inputs, rewrite_inputs,
    sweep_inputs,
};
use craft_logic::plain::{ReadFaults, abc_read_order, abc_read_order_with, aig_of};
use craft_logic::prelude::*;
use craft_logic::recipe::{RECIPE_A_COMMANDS, command_owned};
use craft_logic::script_cases::groups;
use craft_logic::{Faults, from_aig};

/// The recorded jobs of the stage `logic_opt` (`sc-synth/tests/data/logic_opt_jobs`), as
/// `export_job` wrote them. The folder is the one of a sibling crate, read at run time.
fn job_rows() -> Vec<(String, Aig)> {
    let dir = craft_logic::parity::data_dir()
        .join("..")
        .join("..")
        .join("..")
        .join("sc-synth")
        .join("tests")
        .join("data");
    let rows = craft_logic::parity::rows(&dir, "logic_opt_jobs").expect("the job rows");
    assert!(rows.len() >= 5, "{} rows", rows.len());
    rows.iter()
        .map(|r| {
            let aig = craft_logic::parity::read_aig(&r.input).unwrap();
            (format!("job{}", r.name), aig)
        })
        .collect()
}

fn bytes(a: &Aig) -> Vec<u8> {
    craft_aiger::write(a, Format::Binary).expect("write")
}

/// Every input the harness has: the fixture lists, the cases of the scripts, generated jobs.
fn inputs() -> Vec<(String, Aig)> {
    let mut v = Vec::new();
    for list in [
        raw_inputs(),
        refactor_inputs(),
        dc2_inputs(),
        balance_inputs(),
        rewrite_inputs(),
        sweep_inputs(),
    ] {
        v.extend(list);
    }
    for g in groups() {
        v.extend(g.inputs());
    }
    v.extend(job_rows());
    for (n, seed) in [(300usize, 3u64), (2000, 5), (6000, 11)] {
        let text = crate::network_time::gen_aag(n, seed);
        let aig = craft_aiger::read(&text, "gen").expect("generated AIG");
        v.push((format!("gen{n}"), aig));
    }
    v
}

#[test]
fn abc_read_order_is_the_xag_route_byte_for_byte() {
    let mut seen = 0;
    for (name, aig) in inputs() {
        let Ok(x) = from_aig(&aig) else {
            assert!(abc_read_order(&aig).is_err(), "{name}");
            continue;
        };
        match abc_read_order(&aig) {
            Ok(mine) => {
                assert_eq!(bytes(&mine), bytes(&x.to_aig()), "{name}");
                seen += 1;
            }
            // only a model out of order may differ (the second reader of `from_aig`)
            Err(e) => assert!(e.0.contains("defined later"), "{name}: {e}"),
        }
    }
    assert!(seen >= 20, "{seen} inputs compared");
}

#[test]
fn abc_read_order_folds_and_hashes_like_the_xag() {
    // x & !x, x & x, x & 1, equal gates, and a gate read twice
    let aig = Aig {
        max_var: 6,
        inputs: vec![2, 4],
        outputs: vec![6, 8, 10, 12, 13],
        ands: vec![
            AigAnd {
                lhs: 6,
                rhs0: 3,
                rhs1: 2,
            },
            AigAnd {
                lhs: 8,
                rhs0: 4,
                rhs1: 2,
            },
            AigAnd {
                lhs: 10,
                rhs0: 2,
                rhs1: 4,
            },
            AigAnd {
                lhs: 12,
                rhs0: 8,
                rhs1: 10,
            },
        ],
        ..Aig::default()
    };
    let x = from_aig(&aig).unwrap().to_aig();
    let mine = abc_read_order(&aig).unwrap();
    assert_eq!(bytes(&mine), bytes(&x));
    // the complement fold and the hash leave one gate
    assert_eq!(mine.ands.len(), 1);
}

#[test]
fn j2_mutation_no_fold_of_x_and_not_x_is_caught() {
    let aig = Aig {
        max_var: 3,
        inputs: vec![2],
        outputs: vec![4],
        ands: vec![AigAnd {
            lhs: 4,
            rhs0: 3,
            rhs1: 2,
        }],
        ..Aig::default()
    };
    let faults = ReadFaults {
        no_fold_complement: true,
        ..ReadFaults::default()
    };
    let broken = abc_read_order_with(&aig, faults).unwrap();
    assert_ne!(bytes(&broken), bytes(&from_aig(&aig).unwrap().to_aig()));
    assert_eq!(
        bytes(&abc_read_order(&aig).unwrap()),
        bytes(&from_aig(&aig).unwrap().to_aig())
    );
}

#[test]
fn the_reader_refuses_what_from_aig_refuses() {
    let aig = Aig {
        max_var: 2,
        inputs: vec![2],
        latches: vec![craft_aiger::AigLatch {
            lit: 4,
            next: 2,
            reset: craft_aiger::Reset::Zero,
        }],
        ..Aig::default()
    };
    assert!(from_aig(&aig).is_err());
    assert!(abc_read_order(&aig).is_err());
}

/// The network after each command of the recipe, as the old path hands it on.
fn steps(aig: &Aig) -> Vec<craft_logic::inc::IncAig> {
    let mut cur = from_aig(aig).unwrap();
    let mut out = vec![cur.clone()];
    for c in RECIPE_A_COMMANDS {
        cur = command_owned(cur, c).unwrap();
        out.push(cur.clone());
    }
    out
}

#[test]
fn aig_of_is_a_fixed_point_of_the_read_order_after_every_command() {
    let mut n = 0;
    for (name, aig) in inputs() {
        if from_aig(&aig).is_err() || aig.ands.len() > 3000 {
            continue;
        }
        for (k, inc) in steps(&aig).iter().enumerate() {
            let written = aig_of(inc).unwrap();
            let again = abc_read_order(&written).unwrap();
            assert_eq!(bytes(&written), bytes(&again), "{name} step {k}");
            // and it is the function of the network (craft-sim, exhaustive up to 16 inputs)
            let back = from_aig(&written).unwrap();
            assert_eq!(
                equivalent(inc, &back).map(|r| r.0),
                Ok(true),
                "{name} step {k}: the written model has another function"
            );
            n += 1;
        }
    }
    assert!(n >= 100, "{n} networks compared");
}

/// The function check of the test above sees a wrong output polarity and a dropped cone.
#[test]
fn the_function_check_of_aig_of_fails_on_a_wrong_polarity_and_a_dropped_cone() {
    let (name, aig) = inputs()
        .into_iter()
        .find(|(_, a)| from_aig(a).is_ok_and(|x| x.num_gates() > 3))
        .unwrap();
    let inc = from_aig(&aig).unwrap();
    let written = aig_of(&inc).unwrap();
    let same = |m: &Aig| equivalent(&inc, &from_aig(m).unwrap()).map(|r| r.0);
    assert_eq!(same(&written), Ok(true), "{name}");
    let mut flipped = written.clone();
    flipped.outputs[0] ^= 1;
    assert_eq!(same(&flipped), Ok(false), "{name}: polarity");
    let mut dropped = written.clone();
    dropped.outputs[0] = 0;
    assert_eq!(same(&dropped), Ok(false), "{name}: cone");
}

/// The model as plain values: the swapped operands are not binary AIGER, so they are compared
/// as gates.
fn gates(a: &Aig) -> Vec<(u32, u32, u32)> {
    a.ands.iter().map(|g| (g.lhs, g.rhs0, g.rhs1)).collect()
}

#[test]
fn j2_mutation_swapped_operands_in_aig_of_is_caught() {
    let mut caught = 0;
    for (_, aig) in inputs() {
        if from_aig(&aig).is_err() || aig.ands.len() > 3000 {
            continue;
        }
        let mut inc = from_aig(&aig).unwrap();
        if inc.num_ands() == 0 {
            continue;
        }
        let good = gates(&aig_of(&inc).unwrap());
        inc.aux_mut().faults = Faults {
            aig_of_swaps_operands: true,
            ..Faults::default()
        };
        caught += usize::from(gates(&aig_of(&inc).unwrap()) != good);
    }
    assert!(caught >= 10, "{caught}");
}

/// Two gates with one key that nothing hashed (`push_gate` bypasses the table), as a network
/// can hold after edits: `aig_of` makes them one gate.
fn with_unhashed_twins() -> craft_logic::inc::IncAig {
    use craft_logic::net::Kind;
    use craft_logic::storage::Prov;
    let mut inc = craft_logic::inc::IncAig::new(2);
    let (a, b) = (inc.input(0), inc.input(1));
    let g1 = inc.push_gate(Kind::And, [a, b], Prov::default());
    let g2 = inc.push_gate(Kind::And, [a, b], Prov::default());
    for g in [g1, g2] {
        let slot = inc.push_slot(craft_logic::LocalLit::new(g, false));
        let _ = slot;
    }
    inc
}

#[test]
fn aig_of_merges_gates_with_one_key() {
    let inc = with_unhashed_twins();
    let m = aig_of(&inc).unwrap();
    assert_eq!(m.ands.len(), 1);
    // both outputs read the literal of the one AND
    assert_eq!(m.outputs, vec![m.ands[0].lhs, m.ands[0].lhs]);
}

#[test]
fn j2_mutation_no_rehash_in_aig_of_is_caught() {
    let mut inc = with_unhashed_twins();
    inc.aux_mut().faults = Faults {
        aig_of_no_rehash: true,
        ..Faults::default()
    };
    assert_eq!(aig_of(&inc).unwrap().ands.len(), 2);
}

/// `export_job` writes in literal order (`Aig::is_binary_order`), which is what the reader of a
/// job needs: every recorded job is in order, `abc_read_order` takes it and is the `IncAig` route.
/// A model out of order is refused with a message that says so, where `from_aig` reads it with
/// its second reader.
#[test]
fn the_recorded_jobs_are_in_literal_order_and_a_model_out_of_order_is_refused() {
    for (name, aig) in job_rows() {
        assert!(aig.is_binary_order(), "{name}");
        assert_eq!(
            bytes(&abc_read_order(&aig).unwrap()),
            bytes(&from_aig(&aig).unwrap().to_aig()),
            "{name}"
        );
    }
    // gate 6 reads gate 8, which is defined after it
    let out_of_order = Aig {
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
                rhs0: 4,
                rhs1: 2,
            },
        ],
        ..Aig::default()
    };
    assert!(!out_of_order.is_binary_order());
    assert!(from_aig(&out_of_order).is_ok());
    let e = abc_read_order(&out_of_order).unwrap_err();
    assert!(e.0.contains("defined later"), "{e}");
}
