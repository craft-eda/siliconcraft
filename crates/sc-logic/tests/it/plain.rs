//! J2: the job model on plain arrays against the route through the `Xag` and the `IncAig`.
//!
//! `abc_read_order(a)` is `from_aig(a).to_aig()` and `aig_of(&inc)` is `from_inc(&inc).to_aig()`,
//! byte for byte (the written AIGER), on the parity inputs, the fixtures and generated jobs.
//! Faults: `x & !x` not folded (`ReadFaults`), operands swapped and no rehash (`Faults`).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers on small fixed inputs"
)]

use sc_aiger::{Aig, AigAnd, Format};
use sc_logic::parity::{
    balance_inputs, dc2_inputs, raw_inputs, refactor_inputs, rewrite_inputs, sweep_inputs,
};
use sc_logic::plain::{ReadFaults, abc_read_order, abc_read_order_with, aig_of};
use sc_logic::prelude::*;
use sc_logic::recipe::{RECIPE_A_COMMANDS, command_owned};
use sc_logic::rwr::{from_inc, to_inc};
use sc_logic::script_cases::groups;
use sc_logic::{Faults, from_aig};

fn bytes(a: &Aig) -> Vec<u8> {
    sc_aiger::write(a, Format::Binary).expect("write")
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
    for (n, seed) in [(300usize, 3u64), (2000, 5), (6000, 11)] {
        let text = crate::network_time::gen_aag(n, seed);
        let aig = sc_aiger::read(&text, "gen").expect("generated AIG");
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
        latches: vec![sc_aiger::AigLatch {
            lit: 4,
            next: 2,
            reset: sc_aiger::Reset::Zero,
        }],
        ..Aig::default()
    };
    assert!(from_aig(&aig).is_err());
    assert!(abc_read_order(&aig).is_err());
}

/// The network after each command of the recipe, as the old path hands it on.
fn steps(aig: &Aig) -> Vec<sc_logic::inc::IncAig> {
    let x = from_aig(aig).unwrap();
    let mut cur = to_inc(&x).unwrap();
    let mut out = vec![cur.clone()];
    for c in RECIPE_A_COMMANDS {
        cur = command_owned(cur, c).unwrap();
        out.push(cur.clone());
    }
    out
}

#[test]
fn aig_of_is_from_inc_to_aig_byte_for_byte_after_every_command() {
    let mut n = 0;
    for (name, aig) in inputs() {
        if from_aig(&aig).is_err() || aig.ands.len() > 3000 {
            continue;
        }
        for (k, inc) in steps(&aig).iter().enumerate() {
            let old = from_inc(inc).to_aig();
            assert_eq!(bytes(&aig_of(inc)), bytes(&old), "{name} step {k}");
            n += 1;
        }
    }
    assert!(n >= 100, "{n} networks compared");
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
        let mut inc = to_inc(&from_aig(&aig).unwrap()).unwrap();
        if inc.num_ands() == 0 {
            continue;
        }
        let good = gates(&aig_of(&inc));
        inc.aux_mut().faults = Faults {
            aig_of_swaps_operands: true,
            ..Faults::default()
        };
        caught += usize::from(gates(&aig_of(&inc)) != good);
    }
    assert!(caught >= 10, "{caught}");
}

/// Two gates with one key that nothing hashed (`push_gate` bypasses the table), as a network
/// can hold after edits: `from_inc` makes them one gate, and so must `aig_of`.
fn with_unhashed_twins() -> sc_logic::inc::IncAig {
    use sc_logic::net::Kind;
    use sc_logic::storage::Prov;
    let mut inc = sc_logic::inc::IncAig::new(2);
    let (a, b) = (inc.input(0), inc.input(1));
    let g1 = inc.push_gate(Kind::And, [a, b], Prov::default());
    let g2 = inc.push_gate(Kind::And, [a, b], Prov::default());
    for g in [g1, g2] {
        let slot = inc.push_slot(sc_logic::LocalLit::new(g, false));
        let _ = slot;
    }
    inc
}

#[test]
fn aig_of_merges_gates_with_one_key_as_from_inc_does() {
    let inc = with_unhashed_twins();
    let old = from_inc(&inc).to_aig();
    assert_eq!(old.ands.len(), 1);
    assert_eq!(bytes(&aig_of(&inc)), bytes(&old));
}

#[test]
fn j2_mutation_no_rehash_in_aig_of_is_caught() {
    let mut inc = with_unhashed_twins();
    inc.aux_mut().faults = Faults {
        aig_of_no_rehash: true,
        ..Faults::default()
    };
    assert_eq!(aig_of(&inc).ands.len(), 2);
}
