//! The worker script in one session of a job-local Bit IR (`script_in`) against the conversion
//! path (`from_aig`, `recipe_a`, `sweep`, `dc2`, `Xag::to_aig`): the same answers byte for byte
//! (J1 on the fixtures; the recorded job rows are in `sc-synth`), a clean open of the scratch
//! module (J5) and a cost by the job (J6).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers on small fixed inputs"
)]

use sc_aiger::{Aig, AigAnd, Format};
use sc_bit::BitIr;
use sc_bit::Probes;
use sc_bit::aiger::aig_to_module;
use sc_bit::flat::Serial;
use sc_kernel::Job;
use sc_logic::dar::{Dc2Params, dc2};
use sc_logic::parity::{
    balance_inputs, dc2_inputs, raw_inputs, refactor_inputs, rewrite_inputs, sweep_inputs,
};
use sc_logic::plain::{ReadFaults, abc_read_order, abc_read_order_with};
use sc_logic::recipe::{recipe_a, script_in, sweep};
use sc_logic::script_cases::groups;
use sc_logic::{BitNet, Faults, OpenReport, from_aig};

const CONFLICTS: u64 = 3000;

fn bytes(a: &Aig) -> Vec<u8> {
    sc_aiger::write(a, Format::Binary).expect("write")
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
            sc_aiger::read(&text, "gen").expect("generated AIG"),
        ));
    }
    v.into_iter().filter(|(_, a)| from_aig(a).is_ok()).collect()
}

/// The answers of the conversion path: `(first, last)`.
fn conversion(aig: &Aig) -> (Aig, Aig) {
    let x = recipe_a(&from_aig(aig).unwrap()).unwrap();
    let first = x.to_aig();
    let (swept, _) = sweep(&x, CONFLICTS, &Job::default()).unwrap();
    let last = dc2(&swept, Dc2Params::default()).unwrap().to_aig();
    (first, last)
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

/// The rows the probes counted and the bytes of the session for the whole script on module
/// `a`, in an IR that holds a module `b` of `others` gates before it.
fn work(others: usize) -> (u64, u64) {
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
    script_in(&mut net, 2, CONFLICTS, &Job::default()).unwrap();
    let bytes: u64 = net.footprint().iter().map(|(_, b)| b.used).sum();
    (ir.probes().rows.get(), bytes)
}

#[test]
fn j6_a_job_of_one_module_reads_no_row_of_another_and_its_memory_follows_its_own_nodes() {
    let small = work(20);
    let big = work(4000);
    assert_eq!(small, big);
    assert!(small.0 > 0 && small.1 > 0, "{small:?}");
}
