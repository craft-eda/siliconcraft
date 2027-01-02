//! The commands of the worker script in a row against ABC, on the smallest networks that told the
//! ports apart from ABC (`craft_logic::script_cases`), and the parts of the network in memory that
//! those cases exercise.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers on small fixed inputs"
)]

use craft_logic::OutSlot;
use craft_logic::prelude::*;
use std::path::PathBuf;

use craft_logic::inc::IncAig;
use craft_logic::net::from_aig;
use craft_logic::parity::via_inc;
use craft_logic::parity::{
    Compare, Recipe, Verdict, check, data_dir, read_aig, regenerate, rows, run,
};
use craft_logic::script_cases::{Group, groups};
use craft_logic::{LocalLit, NetError, isomorphic};

fn port(g: &Group) -> impl Fn(&craft_aiger::Aig) -> Result<IncAig, NetError> + '_ {
    move |aig| via_inc(&from_aig(aig)?, g.commands)
}

#[test]
fn every_group_is_node_for_node_the_output_of_abc() {
    for g in groups() {
        let reports = check(&data_dir(), &g.pass(), Compare::Isomorphic, &port(g)).unwrap();
        assert_eq!(reports.len(), g.inputs().len(), "{}", g.pass());
        for r in &reports {
            assert_eq!(r.verdict, Verdict::Isomorphic, "{} {}", g.pass(), r.name);
            assert_eq!(r.ours, r.reference, "{} {}", g.pass(), r.name);
        }
    }
}

#[test]
fn the_recorded_rows_name_their_source() {
    for g in groups() {
        let rs = rows(&data_dir(), &g.pass()).unwrap();
        assert_eq!(rs.len(), g.inputs().len());
        for r in rs {
            assert_eq!(r.tool, "abc");
            assert_eq!(r.command, g.script(), "{}", r.name);
            assert_eq!(r.commit.len(), 40, "{}", r.name);
            assert!(r.input.exists() && r.expected.exists());
        }
    }
}

#[test]
fn the_sizes_of_abc_on_the_cases_are_those_of_the_rows() {
    let mut sizes = Vec::new();
    for g in groups() {
        for r in run(&data_dir(), &g.pass(), Compare::Isomorphic, &port(g)).unwrap() {
            sizes.push((r.name, r.reference));
        }
    }
    let names: Vec<&str> = sizes.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "stale_cuts",
            "replace_cascade",
            "balance_then_rewrite",
            "operand_order",
            "recipe_a_one",
            "recipe_a_two"
        ]
    );
    let n: Vec<u32> = sizes.iter().map(|(_, n)| *n).collect();
    assert_eq!(n, [5, 3, 10, 13, 8, 6]);
}

/// The cases of the groups with more than one command need the network in memory: the commands
/// one by one on the networks as the reader strashes them (the node order of the file, as the
/// parity rows of a single command have it) are not the output of ABC.
#[test]
fn a_case_of_a_script_is_not_reproduced_by_the_commands_one_by_one() {
    // the group of `operand_order` is not one of them: it shows the order of the operands that
    // `Abc_NtkReassignIds` leaves, which the commands one by one also give
    let needs_memory =
        |g: &Group| g.pass() != "script_balance_rewrite_refactor" && g.commands.len() > 1;
    for g in groups().iter().filter(|g| needs_memory(g)) {
        let mut differs = 0;
        for r in rows(&data_dir(), &g.pass()).unwrap() {
            let mut x = from_aig(&read_aig(&r.input).unwrap()).unwrap();
            for c in g.commands {
                // the network is written and read again between the commands
                x = from_aig(&via_inc(&x, &[c]).unwrap().to_aig()).unwrap();
            }
            let abc = from_aig(&read_aig(&r.expected).unwrap()).unwrap();
            differs += u32::from(!isomorphic(&x, &abc));
        }
        assert!(differs > 0, "{}", g.pass());
    }
}

#[test]
fn reassigned_ids_follow_the_walk_from_the_outputs_and_sort_the_operands() {
    // x = i0 & i1, y = i1 & i2, z = x & y; out0 = x, out1 = z; then x is replaced by
    // w = i0 & i2 (made last): out0 reads w, z reads (y, w).
    let mut a = IncAig::new(3);
    AigOps::add_output(&mut a);
    AigOps::add_output(&mut a);
    let (i0, i1, i2) = (a.input(0), a.input(1), a.input(2));
    let x = a.and(i0, i1);
    let y = a.and(i1, i2);
    let z = a.and(x, y);
    a.set_output(OutSlot(0), x);
    a.set_output(OutSlot(1), z);
    let w = a.and(i0, i2);
    a.replace(x.node(), w, false);
    assert!(a.is_and(w.node()) && !a.is_and(x.node()));
    a.renumber();
    // constant, 3 inputs, then w, y, z in the order the outputs reach them
    assert_eq!(a.num_ids(), 7);
    assert_eq!(a.num_ands(), 3);
    assert_eq!(a.output(0), LocalLit::new(4, false));
    assert_eq!(a.output(1), LocalLit::new(6, false));
    // z read (y, w) and reads (w, y) now: w has the id 4 and y the id 5
    assert_eq!(
        a.fanins(6),
        Some([LocalLit::new(4, false), LocalLit::new(5, false)])
    );
    assert_eq!(a.fanins(4), Some([i0, i2]));
    assert_eq!(a.fanins(5), Some([i1, i2]));
}

#[test]
fn replace_reports_the_nodes_that_left_the_table_once() {
    let mut a = IncAig::new(3);
    AigOps::add_output(&mut a);
    let (i0, i1, i2) = (a.input(0), a.input(1), a.input(2));
    let x = a.and(i0, i1);
    let y = a.and(x, i2);
    a.set_output(OutSlot(0), y);
    let w = a.and(i0, i2);
    a.replace(x.node(), w, false);
    let gone = a.take_unhashed();
    // y was changed in place, x was deleted
    assert!(gone.contains(&y.node()), "{gone:?}");
    assert!(gone.contains(&x.node()), "{gone:?}");
    assert_eq!(a.take_unhashed(), Vec::<u32>::new());
}

/// Rewrites `tests/data/script_*` with the ABC of the nix pin. Run by hand:
/// `nix develop .#ref -c cargo nextest run -p craft-logic --run-ignored only`.
#[test]
#[ignore = "runs ABC: needs SC_ABC (nix develop .#ref)"]
fn regenerate_script_rows_with_abc() {
    let abc = PathBuf::from(std::env::var("SC_ABC").expect("SC_ABC is set by `nix develop .#ref`"))
        .join("bin")
        .join("abc");
    for g in groups() {
        let script = g.script();
        let recipe = Recipe {
            tool: &abc,
            tool_name: "abc",
            script: &script,
            commit: "bd23a971519f70b1a8dbb8d0a2c0574eeb69af69",
            date: "2026-11-29",
        };
        regenerate(&data_dir(), &g.pass(), &recipe, &g.inputs()).unwrap();
    }
}
