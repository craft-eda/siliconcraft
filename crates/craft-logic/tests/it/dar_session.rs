//! `&dc2` and the steps of its script on the session of a Bit IR module: the result is that of
//! ABC node for node, the function of the module is kept, roles, pins and region tags are kept on
//! every edit path, the result is the same at any thread count, and the work follows the module.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_logic::dar::{DarStep, dar_step_in};
use craft_logic::fixtures::dc2_inputs;
use craft_logic::inc::IncAig;
use craft_logic::net::from_aig;
use craft_logic::parity::{Compare, Verdict, check, data_dir, via_session_ir};
use craft_logic::{Faults, NetError, isomorphic};

use super::rewrite_session::committed_ir_is_valid;

fn session(
    cmds: &'static [&'static str],
) -> impl Fn(&craft_aiger::Aig) -> Result<IncAig, NetError> {
    move |aig| {
        let (x, ir, m) = via_session_ir(aig, cmds, Faults::default())?;
        committed_ir_is_valid(&ir, m).map_err(NetError)?;
        Ok(x)
    }
}

// ---- I1b: parity on the session ----

#[test]
fn dc2_on_a_session_is_node_for_node_the_output_of_abc() {
    let reports = check(&data_dir(), "dc2", Compare::Isomorphic, &session(&["&dc2"])).unwrap();
    assert_eq!(reports.len(), dc2_inputs().len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        assert_eq!(r.ours, r.reference, "{}", r.name);
    }
}

/// One step of the script on an `IncAig`, as the commands of the session run it.
fn step_on_incaig(aig: &craft_aiger::Aig, step: DarStep, zeros: bool) -> IncAig {
    let mut a = from_aig(aig).unwrap();
    dar_step_in(&mut a, step, true, zeros);
    a
}

/// Every step of the script alone on a session is the same step on an `IncAig`, node for node, on
/// the inputs of the rows of `&dc2`: the one copy of each algorithm runs on both storages.
#[test]
fn each_step_of_the_script_on_a_session_is_the_step_on_an_incaig() {
    let steps: [(&'static [&'static str], DarStep, bool); 5] = [
        (&["Dar_ManRewrite"], DarStep::Rewrite, false),
        (&["Dar_ManRewrite -z"], DarStep::Rewrite, true),
        (&["Dar_ManRefactor"], DarStep::Refactor, false),
        (&["Dar_ManRefactor -z"], DarStep::Refactor, true),
        (&["Dar_ManBalance"], DarStep::Balance, false),
    ];
    for (cmds, step, zeros) in steps {
        for (name, aig) in dc2_inputs() {
            let want = step_on_incaig(&aig, step, zeros);
            let (got, ir, m) = via_session_ir(&aig, cmds, Faults::default()).unwrap();
            committed_ir_is_valid(&ir, m).unwrap();
            assert!(isomorphic(&got, &want), "{} {name}", cmds[0]);
        }
    }
}

/// The worker's script in one session, `&dc2` included: the commands of the recipe, the sweep and
/// `&dc2`, with no commit between them, give the same network as the commands one after the other
/// on an `IncAig` (the sweep and `&dc2` through their `IncAig` entry points).
#[test]
fn the_whole_script_in_one_session_is_the_script_on_an_incaig() {
    use craft_kernel::Job;
    use craft_logic::dar::Dc2Params;
    use craft_logic::fixtures::balance_inputs;
    use craft_logic::fraig::{FraigParams, fraig_in};
    use craft_logic::parity::{dc2_via_inc, via_inc};
    use craft_logic::recipe::RECIPE_A_COMMANDS;

    let mut cmds: Vec<&str> = RECIPE_A_COMMANDS.to_vec();
    cmds.extend(["fraig", "&dc2"]);
    let mut n = 0;
    for (name, aig) in balance_inputs().into_iter().chain(dc2_inputs()) {
        let x = via_inc(&from_aig(&aig).unwrap(), &RECIPE_A_COMMANDS).unwrap();
        let mut swept = x.clone();
        fraig_in(&mut swept, &FraigParams::default(), &Job::default()).unwrap();
        let want = dc2_via_inc(&swept, Dc2Params::default());
        let (got, ir, m) = via_session_ir(&aig, &cmds, Faults::default()).unwrap();
        committed_ir_is_valid(&ir, m).unwrap();
        assert!(isomorphic(&got, &want), "{name}");
        n += 1;
    }
    assert!(n >= 30, "{n} inputs");
}
