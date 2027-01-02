//! The merges of the sweepers on the small corpus are certified: for each network the swept
//! network and the input are one miter (a bad state that is the OR of the XORs of the outputs),
//! and the certificate checker of the equivalence stage (`fc-cert`, the own split checker
//! of the certifaiger obligations) accepts that the bad state is unreachable. The sweep is the
//! one in the session of a Bit IR module, with the seed of the defaults. The sweeper's own
//! encoder with a clause made one literal shorter (`Faults::sweep_encoder_shortens_clause`) makes
//! wrong merges, and the check rejects them: the test can fail. (A clause left out would say less
//! than the gate and only cost proofs, so the fault is a shorter clause.)
//!
//! The corpus is the inputs of the sweep rows (the raw inputs of the node passes are in it) and,
//! when `SC_EPFL` names the EPFL benchmarks, the EPFL circuits of up to 5000 gates. The flat body
//! of `ibex.minimal` has no fixture without a flow run, so it is not in the corpus.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "a failed unwrap is a failed test; sizes are small"
)]

use craft_aiger::{Aig, AigAnd, Format};
use craft_bit::BitIr;
use craft_bit::aiger::{aig_to_module, module_to_aig};
use craft_bit::flat::Serial;
use craft_kernel::Job;
use craft_logic::BitNet;
use craft_logic::Faults;
use craft_logic::fixtures::sweep_inputs;
use craft_logic::fraig::{FraigParams, fraig_in};
use craft_logic::inc::IncAig;
use craft_logic::net::from_aig;
use craft_logic::parity::via_session_ir;
use craft_sat::{BatSolver, Budget, Lit, SatResult, SatSolver};
use fc_cert::aiger::read;
use fc_cert::check::{Options, check};
use fc_cert::solver::{Answer, Cnf, SolveError, Solver};

/// The in-process solver of `craft-sat` behind the interface of the certificate checker.
struct InProcess;

impl Solver for InProcess {
    fn solve(&self, cnf: &Cnf, _slot: usize) -> Result<Answer, SolveError> {
        let mut s = BatSolver::new();
        let vars: Vec<_> = (0..cnf.vars).map(|_| s.new_var()).collect();
        let mut clause: Vec<Lit> = Vec::new();
        for &l in &cnf.lits {
            if l == 0 {
                s.add_clause(&clause);
                clause.clear();
            } else {
                clause.push(Lit::new(vars[(l.unsigned_abs() - 1) as usize], l > 0));
            }
        }
        match s.solve(&[], Budget::UNLIMITED, &Job::default()) {
            Ok(SatResult::Sat(_)) => Ok(Answer::Sat),
            Ok(SatResult::Unsat(_)) => Ok(Answer::Unsat),
            Ok(SatResult::Exhausted) => Err(SolveError::Stopped),
            Err(e) => Err(SolveError::Tool(e.message)),
        }
    }
}

/// The miter of two networks over the same inputs as an AIGER model with one bad state: the two
/// networks are copied as they are (no hashing, so a merge is not hidden by the strash), and the
/// bad state is some output that differs.
fn miter(x: &IncAig, y: &IncAig) -> Aig {
    let (a, b) = (x.to_aig(), y.to_aig());
    let n = a.inputs.len() as u32;
    let mut ands: Vec<AigAnd> = Vec::new();
    let mut next = 1 + n;
    let copy = |g: &Aig, ands: &mut Vec<AigAnd>, next: &mut u32| -> Vec<u32> {
        let base = *next;
        let map = |l: u32| -> u32 {
            let v = l >> 1;
            let w = if v <= n { v } else { base + (v - 1 - n) };
            (w << 1) | (l & 1)
        };
        for gate in &g.ands {
            let (p, q) = (map(gate.rhs0), map(gate.rhs1));
            ands.push(AigAnd {
                lhs: map(gate.lhs),
                rhs0: p.max(q),
                rhs1: p.min(q),
            });
        }
        *next += g.ands.len() as u32;
        g.outputs.iter().map(|&l| map(l)).collect()
    };
    let ox = copy(&a, &mut ands, &mut next);
    let oy = copy(&b, &mut ands, &mut next);
    let and = |p: u32, q: u32, ands: &mut Vec<AigAnd>, next: &mut u32| -> u32 {
        let lhs = *next << 1;
        *next += 1;
        ands.push(AigAnd {
            lhs,
            rhs0: p.max(q),
            rhs1: p.min(q),
        });
        lhs
    };
    // the OR of the XORs: !( AND of !(p ^ q) ), with p ^ q = !(!(p & !q) & !(!p & q))
    let mut all_equal = 1;
    for (&p, &q) in ox.iter().zip(&oy) {
        let l = and(p, q ^ 1, &mut ands, &mut next);
        let r = and(p ^ 1, q, &mut ands, &mut next);
        let eq = and(l ^ 1, r ^ 1, &mut ands, &mut next);
        all_equal = and(all_equal, eq, &mut ands, &mut next);
    }
    Aig {
        max_var: next - 1,
        inputs: (1..=n).map(|i| i << 1).collect(),
        bad: vec![all_equal ^ 1],
        ands,
        ..Aig::default()
    }
}

/// The witness of a combinational model: the same inputs and the invariant "true".
fn witness(n: u32) -> Aig {
    Aig {
        max_var: n,
        inputs: (1..=n).map(|i| i << 1).collect(),
        outputs: vec![0],
        ..Aig::default()
    }
}

fn load(a: &Aig) -> fc_cert::aiger::Aig {
    read(craft_aiger::write(a, Format::Ascii).unwrap().as_slice()).unwrap()
}

/// The corpus: the inputs of the sweep rows (the raw inputs are part of them) and the EPFL
/// circuits of up to 5000 gates when `SC_EPFL` is set, as the reader strashes them.
fn corpus() -> Vec<(String, IncAig)> {
    let mut v: Vec<(String, craft_aiger::Aig)> = sweep_inputs();
    if let Some(dir) = std::env::var_os("SC_EPFL") {
        for sub in ["arithmetic", "random_control"] {
            let Ok(rd) = std::fs::read_dir(std::path::Path::new(&dir).join(sub)) else {
                continue;
            };
            let mut files: Vec<_> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "aig"))
                .collect();
            files.sort();
            for f in files {
                let bytes = std::fs::read(&f).unwrap();
                let name = f.file_stem().unwrap().to_string_lossy().into_owned();
                let aig = craft_aiger::read(&bytes, &name).unwrap();
                v.push((name, aig));
            }
        }
    }
    v.into_iter()
        .map(|(n, a)| (n, from_aig(&a).unwrap()))
        .filter(|(_, x)| x.num_gates() <= 5000)
        .collect()
}

const SWEEPS: [&str; 3] = ["fraig", "par_fraig", "functional_reduction"];

/// The miter certificate of `x` against `swept` is accepted by the checker.
fn accepted(name: &str, x: &IncAig, swept: &IncAig) -> bool {
    check(
        &load(&miter(x, swept)),
        &load(&witness(x.num_inputs())),
        &InProcess,
        &Options::default(),
    )
    .unwrap_or_else(|e| panic!("{name}: {e:?}"))
    .accepted()
}

/// The sweep of `x` in a session with the parameters and faults given, read back.
fn swept_in_session(x: &IncAig, p: &FraigParams, faults: Faults) -> IncAig {
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&x.to_aig(), &mut ir, "m").unwrap();
    {
        let (mut s, _) = BitNet::open_with(&mut ir, m, &Serial, faults).unwrap();
        fraig_in(&mut s, p, &Job::default()).unwrap();
        s.commit().unwrap();
    }
    from_aig(&module_to_aig(&ir, m).unwrap()).unwrap()
}

#[test]
fn the_merges_of_the_sweepers_on_the_small_corpus_are_certified() {
    let mut merged = 0;
    let mut n = 0;
    let corpus = corpus();
    for (name, x) in &corpus {
        for cmd in SWEEPS {
            let (swept, ..) = via_session_ir(&x.to_aig(), &[cmd], Faults::default()).unwrap();
            assert!(
                accepted(name, x, &swept),
                "{name} {cmd}: the certificate is rejected"
            );
            merged += x.cleanup_dangling().num_gates() - swept.cleanup_dangling().num_gates();
            n += 1;
        }
    }
    assert_eq!(n, 3 * corpus.len(), "{} networks", corpus.len());
    assert!(corpus.len() >= 9, "{} networks", corpus.len());
    assert!(merged > 20, "{merged} gates merged: the corpus is too tame");
}

/// The simulation of one word of patterns and no guided search leaves false classes for the
/// solver to settle; an encoder that says more than the gate settles them wrong.
#[test]
fn an_encoder_with_a_shortened_clause_makes_a_merge_that_the_certificate_rejects() {
    let p = FraigParams {
        words: 1,
        rounds: 0,
        gen_iters: 0,
        ..FraigParams::default()
    };
    let fault = Faults {
        sweep_encoder_shortens_clause: true,
        ..Faults::default()
    };
    let (mut rejected, mut n) = (0, 0);
    for (name, x) in corpus() {
        assert!(
            accepted(&name, &x, &swept_in_session(&x, &p, Faults::default())),
            "{name}: the sweep without the fault is rejected"
        );
        rejected += u32::from(!accepted(&name, &x, &swept_in_session(&x, &p, fault)));
        n += 1;
    }
    assert!(rejected >= 1, "{rejected} of {n} certificates are rejected");
}
