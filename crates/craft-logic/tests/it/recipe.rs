//! The driver of the worker script: the commands in the order of `RECIPE_A`, and the sweep.

use craft_kernel::Job;
use craft_logic::balance::balance_net;
use craft_logic::fraig::{FraigParams, fraig_in};
use craft_logic::inc::IncAig;
use craft_logic::parity::{equivalent, via_inc};
use craft_logic::recipe::RECIPE_A_COMMANDS;
use craft_logic::{BalanceParams, depth, isomorphic};

fn chain(n: u32) -> IncAig {
    let mut x = IncAig::new(n);
    let mut acc = x.input(0);
    for i in 1..n {
        acc = x.and(acc, x.input(i));
    }
    x.add_output(acc);
    x
}

#[test]
fn the_script_has_the_commands_of_the_worker_in_order() {
    // `RECIPE_A` of `sc-synth` without the `strash` that the reader does.
    let script = "balance; rewrite; refactor; balance; rewrite; rewrite -z; balance; \
                  refactor -z; rewrite -z; balance; resub -K 6 -N 2";
    assert_eq!(RECIPE_A_COMMANDS.join("; "), script);
}

#[test]
fn the_steps_chain_the_commands_and_end_at_the_recipe() {
    let x = chain(8);
    let steps: Vec<IncAig> = (1..=RECIPE_A_COMMANDS.len())
        .map(|k| via_inc(&x, &RECIPE_A_COMMANDS[..k]).unwrap())
        .collect();
    assert_eq!(steps.len(), 11);
    let b = balance_net(&x, BalanceParams::default());
    assert!(isomorphic(&steps[0], &b));
    assert!(isomorphic(
        &steps[10],
        &via_inc(&x, &RECIPE_A_COMMANDS).unwrap()
    ));
    assert_eq!(depth(&steps[0]), 3);
    assert_eq!(equivalent(&x, &steps[10]), Ok((true, true)));
}

#[test]
fn an_unknown_command_is_an_error() {
    assert!(via_inc(&chain(3), &["&dc2"]).is_err());
}

#[test]
fn the_sweep_merges_two_structures_of_one_function() {
    let mut x = IncAig::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let ab = x.and(a, b);
    let f = x.and(ab, c);
    let bc = x.and(b, c);
    let g = x.and(a, bc);
    x.add_output(f);
    x.add_output(g);
    assert_eq!(x.num_gates(), 4);
    let p = FraigParams {
        conflicts: Some(100),
        ..FraigParams::default()
    };
    let mut y = x.clone();
    let stats = fraig_in(&mut y, &p, &Job::default()).unwrap();
    assert_eq!(y.num_gates(), 2);
    assert_eq!(y.outputs()[0], y.outputs()[1]);
    assert_eq!(stats.open, 0);
}
