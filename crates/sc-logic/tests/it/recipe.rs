//! The driver of the worker script: the commands in the order of `RECIPE_A`, and the sweep.

use sc_kernel::Job;
use sc_logic::parity::equivalent;
use sc_logic::recipe::{
    RECIPE_A_COMMANDS, command, recipe_a, recipe_a_renumbered, recipe_a_steps, sweep,
};
use sc_logic::{BalanceParams, Xag, balance, depth, isomorphic};

fn chain(n: u32) -> Xag {
    let mut x = Xag::new(n);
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
    let steps = recipe_a_steps(&x).unwrap();
    assert_eq!(steps.len(), 11);
    let b = balance(&x, None, BalanceParams::default()).unwrap();
    assert!(isomorphic(&steps[0], &b));
    assert!(isomorphic(&steps[10], &recipe_a(&x).unwrap()));
    assert_eq!(depth(&steps[0], None).unwrap(), 3);
    assert_eq!(equivalent(&x, &steps[10]), Ok((true, true)));
}

#[test]
fn an_unknown_command_is_an_error() {
    assert!(command(&chain(3), "&dc2").is_err());
}

#[test]
fn the_sweep_merges_two_structures_of_one_function() {
    let mut x = Xag::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let ab = x.and(a, b);
    let f = x.and(ab, c);
    let bc = x.and(b, c);
    let g = x.and(a, bc);
    x.add_output(f);
    x.add_output(g);
    assert_eq!(x.num_gates(), 4);
    let (y, stats) = sweep(&x, 100, &Job::default()).unwrap();
    assert_eq!(y.num_gates(), 2);
    assert_eq!(y.outputs()[0], y.outputs()[1]);
    assert_eq!(stats.open, 0);
}

#[test]
fn the_renumbered_recipe_computes_the_same_function() {
    let x = chain(9);
    let y = recipe_a_renumbered(&x).unwrap();
    assert_eq!(equivalent(&x, &y), Ok((true, true)));
    assert_eq!(depth(&y, None).unwrap(), 4);
}
