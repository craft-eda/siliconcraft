//! The worker script in one session of a job-local Bit IR (`script_in`) against the script on
//! the networks in memory (`parity::script_via_inc`: `from_aig`, `IncAig` commands, `fraig`, `dc2`, `IncAig::to_aig`): the same answers byte for byte
//! (J1 on the fixtures; the recorded job rows are in `sc-synth`), a clean open of the scratch
//! module (J5) and a cost by the job (J6).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers on small fixed inputs"
)]

use craft_aiger::{Aig, AigAnd, Format};
use craft_bit::BitIr;
use craft_bit::Probes;
use craft_bit::aiger::aig_to_module;
use craft_bit::flat::Serial;
use craft_kernel::Job;
use craft_logic::parity::{
    balance_inputs, dc2_inputs, raw_inputs, refactor_inputs, rewrite_inputs, sweep_inputs,
};
use craft_logic::plain::{ReadFaults, abc_read_order, abc_read_order_with};
use craft_logic::recipe::script_in;
use craft_logic::script_cases::groups;
use craft_logic::{BitNet, Faults, OpenReport, from_aig};

const CONFLICTS: u64 = 3000;

fn bytes(a: &Aig) -> Vec<u8> {
    craft_aiger::write(a, Format::Binary).expect("write")
}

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
    for (n, seed) in [(400usize, 3u64), (2500, 5)] {
        let text = crate::network_time::gen_aag(n, seed);
        v.push((
            format!("gen{n}"),
            craft_aiger::read(&text, "gen").expect("generated AIG"),
        ));
    }
    v.into_iter().filter(|(_, a)| from_aig(a).is_ok()).collect()
}

/// The answers of the script on the networks in memory: `(first, last)`.
fn conversion(aig: &Aig) -> (Aig, Aig) {
    let (first, last) =
        craft_logic::parity::script_via_inc(aig, 2, CONFLICTS, &Job::default()).unwrap();
    (first.unwrap(), last)
}

/// The answers of the scratch session, with the faults of the tests.
fn session(aig: &Aig, recipes: u32, faults: Faults) -> (Option<Aig>, Aig) {
    let read = abc_read_order(aig).unwrap();
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&read, &mut ir, "job").unwrap();
    let (mut net, rep) = BitNet::open_with(&mut ir, m, &Serial, faults).unwrap();
    assert_eq!(rep, OpenReport::default());
    script_in(&mut net, recipes, CONFLICTS, &Job::default()).unwrap()
}

#[test]
fn the_session_answers_are_the_conversion_answers_byte_for_byte() {
    let mut n = 0;
    for (name, aig) in inputs() {
        let (first, last) = conversion(&aig);
        let (f, l) = session(&aig, 2, Faults::default());
        assert_eq!(bytes(&f.unwrap()), bytes(&first), "{name} first");
        assert_eq!(bytes(&l), bytes(&last), "{name} last");
        // recipe 1: the current script alone is the answer
        let (none, only) = session(&aig, 1, Faults::default());
        assert!(none.is_none());
        assert_eq!(bytes(&only), bytes(&first), "{name} recipe 1");
        n += 1;
    }
    assert!(n >= 20, "{n} inputs");
}

/// The gates as plain values: swapped operands are not binary AIGER, so they cannot be written.
fn gates(a: &Aig) -> Vec<(u32, u32, u32)> {
    a.ands.iter().map(|g| (g.lhs, g.rhs0, g.rhs1)).collect()
}

#[test]
fn j1_mutation_swapped_operands_in_aig_of_is_caught() {
    let faults = Faults {
        aig_of_swaps_operands: true,
        ..Faults::default()
    };
    let mut caught = 0;
    for (_, aig) in inputs() {
        let (first, last) = conversion(&aig);
        let (f, l) = session(&aig, 2, faults);
        caught += usize::from(gates(&l) != gates(&last) || gates(&f.unwrap()) != gates(&first));
    }
    assert!(caught >= 10, "{caught}");
}

/// A job with two equal gates that a fault of the reader leaves unmerged.
fn duplicated_job() -> Aig {
    Aig {
        max_var: 5,
        inputs: vec![2, 4],
        outputs: vec![6, 8],
        ands: vec![
            AigAnd {
                lhs: 6,
                rhs0: 4,
                rhs1: 2,
            },
            AigAnd {
                lhs: 8,
                rhs0: 4,
                rhs1: 2,
            },
        ],
        ..Aig::default()
    }
}

#[test]
fn j5_the_scratch_open_of_a_strashed_job_reports_nothing() {
    for (name, aig) in inputs() {
        let read = abc_read_order(&aig).unwrap();
        let mut ir = BitIr::new();
        let (m, _) = aig_to_module(&read, &mut ir, "job").unwrap();
        let (_, rep) = BitNet::open(&mut ir, m, &Serial).unwrap();
        assert_eq!(rep, OpenReport::default(), "{name}");
    }
    let read = abc_read_order(&duplicated_job()).unwrap();
    assert_eq!(read.ands.len(), 1);
}

#[test]
fn j5_a_job_that_is_not_strashed_opens_with_a_report() {
    let read = abc_read_order_with(
        &duplicated_job(),
        ReadFaults {
            no_rehash: true,
            ..ReadFaults::default()
        },
    )
    .unwrap();
    assert_eq!(read.ands.len(), 2);
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&read, &mut ir, "job").unwrap();
    let (_, rep) = BitNet::open(&mut ir, m, &Serial).unwrap();
    assert_ne!(rep, OpenReport::default());
    assert!(rep.duplicates > 0, "{rep:?}");
}

/// The rows the probes counted and the bytes of the session (used and allocated) for the whole
/// script on module `a`, in an IR that holds a module `b` of `others` gates before it.
fn work(others: usize) -> (u64, u64, u64, u64) {
    let mut ir = BitIr::new();
    let mb = ir.add_module("b");
    let ins: Vec<_> = (0..6).map(|i| ir.add_input(mb, "i", i).unwrap()).collect();
    let mut sig = ins.clone();
    let mut s = 12345u64;
    for _ in 0..others {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let lo = sig.len().saturating_sub(16);
        let x = sig[lo + (s >> 33) as usize % (sig.len() - lo)];
        let y = sig[lo + (s >> 13) as usize % (sig.len() - lo)];
        sig.push(ir.and(mb, x, y, None).unwrap());
    }
    ir.add_output(mb, "o", 0, *sig.last().unwrap()).unwrap();
    let job =
        abc_read_order(&inputs().into_iter().find(|(n, _)| n == "gen400").unwrap().1).unwrap();
    let (m, _) = aig_to_module(&job, &mut ir, "a").unwrap();
    ir.set_probes(Probes::counting());
    let (mut net, _) = BitNet::open(&mut ir, m, &Serial).unwrap();
    // the arrays at the open: the script renumbers them, so only the open shows their first size
    let at_open: u64 = net.footprint().iter().map(|(_, b)| b.used + b.cap).sum();
    script_in(&mut net, 2, CONFLICTS, &Job::default()).unwrap();
    let used: u64 = net.footprint().iter().map(|(_, b)| b.used).sum();
    let cap: u64 = net.footprint().iter().map(|(_, b)| b.cap).sum();
    (ir.probes().rows.get(), used, cap, at_open)
}

#[test]
fn j6_a_job_of_one_module_reads_no_row_of_another_and_its_memory_follows_its_own_nodes() {
    let small = work(20);
    let big = work(4000);
    assert_eq!(small, big);
    assert!(
        small.0 > 0 && small.1 > 0 && small.2 > 0 && small.3 > 0,
        "{small:?}"
    );
}

/// `commands`, then the sweep script, in one session with the given faults.
fn sweep_after(aig: &Aig, commands: &[&str], faults: Faults) -> Aig {
    use craft_logic::recipe::{command_in, sweep_in};
    let read = abc_read_order(aig).unwrap();
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&read, &mut ir, "job").unwrap();
    let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, faults).unwrap();
    for c in commands {
        command_in(&mut net, c).unwrap();
    }
    sweep_in(&mut net, CONFLICTS, &Job::default()).unwrap()
}

/// `&get -n` is the copy in the order of a walk from the outputs. A session whose last command
/// leaves the nodes in the order they were made (`balance`: the new network, no renumbering) is
/// not in that order, so the sweep reads another order and can end in another network.
#[test]
fn j1_mutation_no_get_n_is_caught_after_a_command_that_leaves_the_order() {
    let skip = Faults {
        skip_get_n: true,
        ..Faults::default()
    };
    let mut caught = 0;
    for (_, aig) in inputs() {
        let with = sweep_after(&aig, &["balance"], Faults::default());
        let without = sweep_after(&aig, &["balance"], skip);
        caught += usize::from(gates(&with) != gates(&without));
    }
    assert!(caught > 0, "no input depends on the order `&get -n` gives");
}

/// After the commands of the recipe the sweep sees the order of `&get -n` already: the last
/// command, `resub`, ends in `renumber`, a walk from the outputs with the lower operand first,
/// which is the walk of `aig_dup_dfs`.
#[test]
fn the_end_of_the_recipe_is_already_in_the_order_of_get_n() {
    use craft_logic::recipe::RECIPE_A_COMMANDS;
    let skip = Faults {
        skip_get_n: true,
        ..Faults::default()
    };
    for (name, aig) in inputs() {
        let with = sweep_after(&aig, &RECIPE_A_COMMANDS, Faults::default());
        let without = sweep_after(&aig, &RECIPE_A_COMMANDS, skip);
        assert_eq!(gates(&with), gates(&without), "{name}");
    }
}

/// The answers of the script in a scratch session ([`BitNet::open_scratch`]), with the report of
/// the open asserted clean.
fn scratch_session(aig: &Aig, recipes: u32) -> (Option<Aig>, Aig) {
    let read = abc_read_order(aig).unwrap();
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&read, &mut ir, "job").unwrap();
    let (mut net, rep) = BitNet::open_scratch(&mut ir, m, &Serial).unwrap();
    assert_eq!(rep, OpenReport::default());
    script_in(&mut net, recipes, CONFLICTS, &Job::default()).unwrap()
}

#[test]
fn a_scratch_session_gives_the_answers_of_a_normal_one_byte_for_byte() {
    let mut n = 0;
    for (name, aig) in inputs() {
        for recipes in [1, 2] {
            let (nf, nl) = session(&aig, recipes, Faults::default());
            let (sf, sl) = scratch_session(&aig, recipes);
            assert_eq!(
                nf.as_ref().map(bytes),
                sf.as_ref().map(bytes),
                "{name} first"
            );
            assert_eq!(bytes(&nl), bytes(&sl), "{name} last, {recipes} recipes");
        }
        n += 1;
    }
    assert!(n >= 20, "{n} inputs");
}

#[test]
fn a_scratch_session_keeps_no_log_and_refuses_commit() {
    let text = crate::network_time::gen_aag(2500, 5);
    let aig = craft_aiger::read(&text, "gen").unwrap();
    let read = abc_read_order(&aig).unwrap();
    let journal = |scratch: bool| {
        let mut ir = BitIr::new();
        let (m, _) = aig_to_module(&read, &mut ir, "job").unwrap();
        let (mut net, _) = if scratch {
            BitNet::open_scratch(&mut ir, m, &Serial).unwrap()
        } else {
            BitNet::open(&mut ir, m, &Serial).unwrap()
        };
        script_in(&mut net, 2, CONFLICTS, &Job::default()).unwrap();
        let parts = net.footprint();
        let used = |name: &str| {
            parts
                .iter()
                .find(|(n, _)| *n == name)
                .map_or(0, |(_, b)| b.used)
        };
        let refused = net.commit().is_err_and(|e| e.code().as_str() == "BIT0008");
        (used("journal"), used("edits"), refused)
    };
    let (nj, ne, n_refused) = journal(false);
    let (sj, se, s_refused) = journal(true);
    // a normal session commits
    assert!(nj > 0 && ne > 0, "{nj} {ne}");
    assert!(!n_refused);
    assert_eq!((sj, se), (0, 0));
    assert!(s_refused);
}
