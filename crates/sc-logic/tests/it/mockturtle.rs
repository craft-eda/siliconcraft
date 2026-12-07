//! The ports against the recorded output of the mockturtle driver (`nix/mockturtle-driver`):
//! the rows are recorded by an ignored test and graded here by function, size and depth.

#![allow(
    clippy::unwrap_used,
    reason = "test helpers: a failure is the test failing"
)]

use std::path::PathBuf;

use sc_kernel::Job;
use sc_logic::balance::balance_net;
use sc_logic::inc::IncAig;
use sc_logic::net::{NetError, from_aig};
use sc_logic::parity::{
    Compare, MOCKTURTLE_COMMIT, Recipe, RowReport, Verdict, balance_inputs, check, data_dir,
    refactor_inputs, regenerate, rewrite_inputs, rows, sweep_inputs,
};
use sc_logic::refactor::{RefactorParams, refactor_net};
use sc_logic::resub::{ResubParams, resub_net};
use sc_logic::rwr::{RewriteParams, rewrite_net};
use sc_logic::{BalanceParams, FrParams, depth, functional_reduction_in};

type Inputs = fn() -> Vec<(String, sc_aiger::Aig)>;

/// The day the rows of the passes were recorded; a pass that is recorded again takes its own day.
const RECORDED: &str = "2026-11-28";
const RECORDED_SOP_BALANCE: &str = "2026-12-07";

/// The passes of the driver, the data folder of each and its inputs.
const PASSES: [(&str, &str, Inputs); 9] = [
    ("xag-balance", "mt_xag_balance", balance_inputs),
    ("sop-balance", "mt_sop_balance", balance_inputs),
    (
        "cut-rewrite-xag-npn",
        "mt_cut_rewrite_xag_npn",
        rewrite_inputs,
    ),
    ("rewrite-exact", "mt_rewrite_exact", rewrite_inputs),
    ("refactor-sop", "mt_refactor_sop", refactor_inputs),
    ("refactor-dsd", "mt_refactor_dsd", refactor_inputs),
    ("sim-resub", "mt_sim_resub", rewrite_inputs),
    ("aig-resub", "mt_aig_resub", rewrite_inputs),
    (
        "functional-reduction",
        "mt_functional_reduction",
        sweep_inputs,
    ),
];

/// Rewrites `tests/data/mt_*` with the mockturtle driver of the nix pin. Run by hand:
/// `nix develop .#ref -c cargo nextest run -p sc-logic --run-ignored only`.
#[test]
#[ignore = "runs the mockturtle driver: needs SC_MOCKTURTLE (nix develop .#ref)"]
fn regenerate_mockturtle_rows() {
    let driver = PathBuf::from(
        std::env::var("SC_MOCKTURTLE").expect("SC_MOCKTURTLE is set by `nix develop .#ref`"),
    )
    .join("bin")
    .join("mockturtle-driver");
    for (pass, folder, inputs) in PASSES {
        // a folder keeps the day it was recorded: only a pass that is recorded again gets today
        let day = if pass == "sop-balance" {
            RECORDED_SOP_BALANCE
        } else {
            RECORDED
        };
        let recipe = Recipe::mockturtle(&driver, pass, day);
        regenerate(&data_dir(), folder, &recipe, &inputs()).unwrap();
    }
}

#[test]
fn the_rows_name_the_driver_pass_and_the_commit() {
    for (pass, folder, inputs) in PASSES {
        let rs = rows(&data_dir(), folder).unwrap();
        assert_eq!(rs.len(), inputs().len(), "{folder}");
        for r in rs {
            assert_eq!(r.tool, "mockturtle", "{folder}/{}", r.name);
            assert_eq!(r.command, pass, "{folder}/{}", r.name);
            assert_eq!(r.commit, MOCKTURTLE_COMMIT, "{folder}/{}", r.name);
        }
    }
}

fn depth_of(x: &IncAig) -> u32 {
    depth(&x.cleanup_dangling())
}

type Port<'a> = &'a dyn Fn(&sc_aiger::Aig) -> Result<IncAig, NetError>;

/// The report of a port against the rows of a folder, with the depth of both networks.
fn grade(folder: &str, ours: Port<'_>) -> Vec<(RowReport, u32, u32)> {
    let reports = check(&data_dir(), folder, Compare::Equivalent, ours).unwrap();
    rows(&data_dir(), folder)
        .unwrap()
        .iter()
        .zip(reports)
        .map(|(row, r)| {
            let aig = sc_logic::parity::read_aig(&row.input).unwrap();
            let theirs = from_aig(&sc_logic::parity::read_aig(&row.expected).unwrap()).unwrap();
            let mine = ours(&aig).unwrap();
            (r, depth_of(&mine), depth_of(&theirs))
        })
        .collect()
}

fn xag_balance(aig: &sc_aiger::Aig) -> Result<IncAig, NetError> {
    Ok(balance_net(&from_aig(aig)?, BalanceParams::default()))
}

/// `balance` against `xag_balance`: the same function everywhere, the same size and depth but
/// for two rows. The rows are AND-only (an AIG has no XOR gate to carry in a file).
#[test]
fn balance_is_the_function_size_and_depth_of_xag_balance_but_for_two_rows() {
    let g = grade("mt_xag_balance", &xag_balance);
    assert_eq!(g.len(), balance_inputs().len());
    for (r, d, t) in &g {
        assert!(
            matches!(r.verdict, Verdict::Equivalent { .. }),
            "{}",
            r.name
        );
        let (want_size, want_depth) = match r.name.as_str() {
            // The reference reads the fanout of the network it is changing.
            "and_heavy_a" => (r.reference + 1, *t),
            "rand_a" => (r.reference, *t + 1),
            _ => (r.reference, *t),
        };
        assert_eq!((r.ours, *d), (want_size, want_depth), "{}", r.name);
    }
}

/// Functional reduction: the same size and depth as mockturtle on every row.
#[test]
fn functional_reduction_is_the_function_size_and_depth_of_mockturtle() {
    let g = grade("mt_functional_reduction", &|aig| {
        let mut x = from_aig(aig)?;
        functional_reduction_in(&mut x, &FrParams::default(), &Job::default())
            .map_err(|e| NetError(e.to_string()))?;
        Ok(x)
    });
    assert_eq!(g.len(), sweep_inputs().len());
    for (r, d, t) in &g {
        assert!(
            matches!(r.verdict, Verdict::Equivalent { .. }),
            "{}",
            r.name
        );
        assert_eq!((r.ours, *d), (r.reference, *t), "{}", r.name);
    }
}

/// The ABC ports give the function of the mockturtle rows of the passes that have no port yet
/// (size and depth differ: another algorithm, not graded).
#[test]
fn abc_ports_keep_the_function_of_the_other_mockturtle_rows() {
    for f in ["mt_cut_rewrite_xag_npn", "mt_rewrite_exact"] {
        grade(f, &|a| {
            Ok(rewrite_net(from_aig(a)?, RewriteParams::default()).0)
        });
    }
    for f in ["mt_refactor_sop", "mt_refactor_dsd"] {
        grade(f, &|a| {
            Ok(refactor_net(from_aig(a)?, RefactorParams::default())?.0)
        });
    }
    for f in ["mt_sim_resub", "mt_aig_resub"] {
        grade(f, &|a| {
            Ok(resub_net(from_aig(a)?, ResubParams::new(8, 2))?.0)
        });
    }
}
