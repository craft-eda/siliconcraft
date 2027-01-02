//! The proved clauses of `craft-blast` for a formula: every operator against `eval::apply` through
//! the clauses, random formulas in the two encodings, planted mistakes, and the words of a
//! report. No external solver is needed, except for the last test, which uses `SC_CADICAL` when
//! the shell `smt` sets it.

use craft_api::diag::Diagnostic;
use craft_blast::proved::{Gates, Sink};
use craft_bv::cadical::{Certified, PROOF, check_store};
use craft_bv::eval::apply;
use craft_bv::generate::random;
use craft_bv::parse::parse;
use craft_bv::solve::{ABSTRACTION, NOT_CERTIFIED};
use craft_bv::store::{Fault, blast_with, blast_words};
use craft_bv::{
    Answer, Arena, Bv, Config, Encoding, Op, Options, Outcome, Proof, TermId, solve_certified,
    solve_with,
};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget, Lit, SatResult, SatSolver, SatStats, Var};

use crate::fuzz::satisfiable;

/// `BatSat` that says its `unsat` is checked: a double for the answers and the words, as the
/// proof of the real engine needs an external solver.
struct Fake {
    sat: BatSolver,
    unsat: bool,
}

impl Fake {
    fn new() -> Self {
        Self {
            sat: BatSolver::new(),
            unsat: false,
        }
    }
}

impl SatSolver for Fake {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn new_var(&mut self) -> Var {
        self.sat.new_var()
    }
    fn num_vars(&self) -> u32 {
        self.sat.num_vars()
    }
    fn add_clause(&mut self, lits: &[Lit]) {
        self.sat.add_clause(lits);
    }
    fn solve(
        &mut self,
        assumptions: &[Lit],
        budget: Budget,
        job: &Job,
    ) -> Result<SatResult, Diagnostic> {
        let r = self.sat.solve(assumptions, budget, job)?;
        self.unsat = matches!(r, SatResult::Unsat(_));
        Ok(r)
    }
    fn reset(&mut self) {
        self.sat.reset();
    }
    fn stats(&self) -> SatStats {
        self.sat.stats()
    }
}

/// Gives clauses to a solver.
struct Feed<'a>(&'a mut BatSolver, u64);

impl Sink for Feed<'_> {
    fn clause(&mut self, clause: &[i32]) -> bool {
        let lits: Vec<Lit> = clause.iter().map(|&l| lit(l)).collect();
        self.0.add_clause(&lits);
        self.1 += 1;
        true
    }
}

impl Certified for Fake {
    fn proof_checked(&self) -> bool {
        self.unsat
    }

    /// The double fills its solver from the store; it has no checker, and says its `unsat` is
    /// checked.
    fn solve_store(
        &mut self,
        gates: Gates,
        roots: &[i32],
        budget: Budget,
        job: &Job,
    ) -> Result<(SatResult, u64), Diagnostic> {
        self.sat.reset();
        while self.sat.num_vars() < gates.vars() {
            self.sat.new_var();
        }
        let mut feed = Feed(&mut self.sat, 0);
        let all: Vec<u32> = (1..=gates.vars()).collect();
        gates
            .write(&all, &mut feed)
            .map_err(|e| Diagnostic::new(craft_bv::cadical::STORE, e.to_string()))?;
        for &r in roots {
            feed.clause(&[r]);
        }
        let clauses = feed.1;
        Ok((self.solve(&[], budget, job)?, clauses))
    }
}

fn lit(l: i32) -> Lit {
    Lit::new(Var(l.unsigned_abs() - 1), l > 0)
}

fn width(op: Op, w: u32) -> u32 {
    match op {
        Op::Eq | Op::Ult | Op::Ule | Op::Slt | Op::Sle => 1,
        Op::Concat => 2 * w,
        _ => w,
    }
}

/// Every operand value of the widths `widths`, the first operand varying slowest.
fn assignments(widths: &[u32]) -> Vec<Vec<Bv>> {
    let total: u32 = widths.iter().sum();
    (0..1u64 << total)
        .map(|mut n| {
            widths
                .iter()
                .map(|&w| {
                    let v = Bv::from_u64(w, n & ((1 << w) - 1));
                    n >>= w;
                    v
                })
                .collect()
        })
        .collect()
}

/// One term of `op` on fresh variables with the widths `widths`, its word through the clauses
/// against `eval::apply` for every operand value, and the result is exactly one value.
fn check_term(
    op: Op,
    widths: &[u32],
    out: u32,
    low: u32,
    fault: Option<Fault>,
) -> Result<(), String> {
    let mut a = Arena::default();
    let vars: Vec<TermId> = widths
        .iter()
        .enumerate()
        .map(|(i, &w)| a.var(&format!("v{i}"), w))
        .collect();
    let mut args = [0u32; 3];
    for (i, v) in vars.iter().enumerate() {
        args[i] = v.0;
    }
    if op == Op::Extract {
        args[1] = low;
    }
    let t = a.intern(op, out, args);
    let store = blast_words(&a, &[t], fault).map_err(|e| format!("{e}"))?;
    let mut sat = BatSolver::new();
    store.add_to(&mut sat).map_err(|e| format!("{e}"))?;
    let word = &store.words[0];
    for values in assignments(widths) {
        let refs: Vec<&Bv> = values.iter().collect();
        let want = apply(op, out, low, &refs);
        let mut given: Vec<Lit> = Vec::new();
        for input in &store.inputs {
            let v = &values[input.var as usize];
            for (i, &b) in input.bits.iter().enumerate() {
                given.push(lit(if v.bit(i as u32) { b } else { -b }));
            }
        }
        let run = |sat: &mut BatSolver, extra: Lit| {
            let mut all = given.clone();
            all.push(extra);
            sat.solve(&all, Budget::UNLIMITED, &Job::default())
                .map_err(|e| format!("{e:?}"))
        };
        for (i, &b) in word.iter().enumerate() {
            let right = lit(if want.bit(i as u32) { b } else { -b });
            let said = format!("{op:?} {widths:?} {values:?} bit {i}");
            if !matches!(run(&mut sat, right)?, SatResult::Sat(_)) {
                return Err(format!("{said}: the right value has no model"));
            }
            if !matches!(run(&mut sat, !right)?, SatResult::Unsat(_)) {
                return Err(format!("{said}: a wrong value has a model"));
            }
        }
    }
    Ok(())
}

const BINARY: [Op; 20] = [
    Op::And,
    Op::Or,
    Op::Xor,
    Op::Add,
    Op::Sub,
    Op::Mul,
    Op::Udiv,
    Op::Urem,
    Op::Sdiv,
    Op::Srem,
    Op::Smod,
    Op::Shl,
    Op::Lshr,
    Op::Ashr,
    Op::Eq,
    Op::Ult,
    Op::Ule,
    Op::Slt,
    Op::Sle,
    Op::Concat,
];

/// Every operator at the widths 1 to `top`, all operand values.
fn check_all(top: u32, ops: &[Op], fault: Option<Fault>) -> Result<(), String> {
    for w in 1..=top {
        for &op in ops {
            check_term(op, &[w, w], width(op, w), 0, fault)?;
        }
    }
    Ok(())
}

#[test]
fn every_binary_operator_is_its_value() {
    check_all(4, &BINARY, None).unwrap();
}

#[test]
fn unary_operators_extracts_extensions_and_ite_are_their_values() {
    for w in 1..=4u32 {
        for op in [Op::Not, Op::Neg] {
            check_term(op, &[w], w, 0, None).unwrap();
        }
        for low in 0..w {
            for out in 1..=w - low {
                check_term(Op::Extract, &[w], out, low, None).unwrap();
            }
        }
        for out in w..=w + 3 {
            check_term(Op::Sext, &[w], out, 0, None).unwrap();
        }
        check_term(Op::Ite, &[1, w, w], w, 0, None).unwrap();
    }
}

#[test]
fn wider_operands_are_their_values_at_the_edges() {
    // All values at 5 bits for the operators with the most structure.
    for op in [
        Op::Udiv,
        Op::Urem,
        Op::Sdiv,
        Op::Srem,
        Op::Smod,
        Op::Ashr,
        Op::Mul,
    ] {
        check_term(op, &[5, 5], 5, 0, None).unwrap();
    }
}

#[test]
fn a_planted_mistake_in_an_operator_is_found() {
    let signed = [Op::Sdiv, Op::Srem, Op::Smod];
    let plant = |fault: Fault, ops: &[Op]| {
        let e = check_all(3, ops, Some(fault)).expect_err(&format!("{fault:?} was not found"));
        assert!(
            e.contains("model"),
            "{fault:?}: the failure is not a value that is wrong: {e}"
        );
    };
    plant(
        Fault::SwappedOperands,
        &[Op::Sub, Op::Ult, Op::Shl, Op::Udiv],
    );
    plant(Fault::ZeroQuotient, &[Op::Udiv]);
    plant(Fault::ZeroQuotient, &[Op::Sdiv]);
    plant(Fault::ZeroRest, &[Op::Urem]);
    plant(Fault::ZeroRest, &[Op::Srem]);
    plant(Fault::ZeroRest, &[Op::Smod]);
    plant(Fault::SignedAsUnsigned, &[Op::Sdiv]);
    plant(Fault::SmodWithoutZero, &[Op::Smod]);
    // The same faults on operators that they do not touch change nothing.
    check_all(3, &[Op::Add, Op::Mul, Op::Eq], Some(Fault::ZeroQuotient)).unwrap();
    check_all(3, &[Op::Srem], Some(Fault::SignedAsUnsigned)).unwrap();
    check_all(3, &signed, None).unwrap();
}

/// The store of `assertions` has a model.
fn store_has_model(a: &Arena, assertions: &[TermId], fault: Option<Fault>) -> bool {
    let store = blast_with(a, assertions, fault).unwrap();
    let mut sat = BatSolver::new();
    store.add_to(&mut sat).unwrap();
    matches!(
        sat.solve(&[], Budget::UNLIMITED, &Job::default()).unwrap(),
        SatResult::Sat(_)
    )
}

#[test]
fn a_dropped_root_is_found() {
    let mut a = Arena::default();
    let x = a.var("x", 3);
    let (one, two) = (a.small(3, 1), a.small(3, 2));
    let first = a.intern(Op::Eq, 1, [x.0, one.0, 0]);
    let second = a.intern(Op::Eq, 1, [x.0, two.0, 0]);
    assert!(!store_has_model(&a, &[first, second], None));
    assert!(store_has_model(
        &a,
        &[first, second],
        Some(Fault::DroppedRoot)
    ));
    // A root that is a constant 0 is refuted by its unit clause.
    let zero = a.small(1, 0);
    assert!(!store_has_model(&a, &[zero], None));
}

/// The answer in one encoding, with a double that says its proofs are checked.
fn run(f: &craft_bv::generate::Random, encoding: Encoding) -> Outcome {
    let mut sat = Fake::new();
    solve_certified(
        &f.arena,
        &f.assertions,
        &mut sat,
        Budget::UNLIMITED,
        &Job::default(),
        &Options {
            encoding,
            ..Options::default()
        },
    )
    .unwrap()
}

#[test]
fn the_two_encodings_answer_like_all_assignments() {
    let (mut formula, mut rewriting, mut clauses) = (0, 0, 0);
    for seed in 0..3000 {
        let f = random(seed, 1 + (seed % 5) as u32, 2, 3 + (seed % 12) as usize);
        let want = satisfiable(&f);
        for encoding in [Encoding::Own, Encoding::Proved] {
            let r = run(&f, encoding);
            match (&r.answer, want) {
                (Answer::Sat(_), true) => assert_eq!(r.proof, Proof::None),
                (Answer::Unsat { by_rewriting }, false) => {
                    // The words never claim more than what was checked.
                    let proof = match (by_rewriting, encoding) {
                        (true, _) => Proof::Rewriting,
                        (false, Encoding::Own) => Proof::Clauses,
                        (false, _) => Proof::Formula,
                    };
                    assert_eq!(r.proof, proof, "seed {seed} {encoding:?}");
                    if encoding == Encoding::Proved {
                        formula += usize::from(proof == Proof::Formula);
                        rewriting += usize::from(proof == Proof::Rewriting);
                    }
                    clauses += usize::from(proof == Proof::Clauses);
                }
                other => panic!("seed {seed} {encoding:?}: {other:?}, satisfiable: {want}"),
            }
        }
    }
    assert!(formula > 200, "{formula} refutations of proved clauses");
    assert!(clauses > 50, "{clauses} refutations of the own clauses");
    assert!(rewriting > 50, "{rewriting} refutations by rewriting");
}

#[test]
fn the_encodings_agree_on_wider_formulas() {
    let budget = Budget {
        conflicts: Some(20_000),
    };
    let (mut decided, mut sat, mut unsat) = (0, 0, 0);
    for seed in 0..400u64 {
        let w = [6, 8, 12, 16, 24, 32, 64][(seed % 7) as usize];
        let f = random(seed + 7000, w, 3, 4 + (seed % 14) as usize);
        let mut answers = Vec::new();
        for encoding in [Encoding::Own, Encoding::Proved] {
            let mut sat = Fake::new();
            let r = solve_certified(
                &f.arena,
                &f.assertions,
                &mut sat,
                budget,
                &Job::default(),
                &Options {
                    encoding,
                    ..Options::default()
                },
            )
            .unwrap_or_else(|e| panic!("seed {seed} {encoding:?}: {e:?}"));
            answers.push(match r.answer {
                Answer::Sat(_) => Some(true),
                Answer::Unsat { .. } => Some(false),
                Answer::Unknown => None,
            });
        }
        let known: Vec<bool> = answers.iter().flatten().copied().collect();
        assert!(
            known.windows(2).all(|p| p[0] == p[1]),
            "seed {seed}: {answers:?}"
        );
        if let Some(&a) = known.first() {
            decided += 1;
            sat += usize::from(a);
            unsat += usize::from(!a);
        }
    }
    assert!(
        decided > 300 && sat > 50 && unsat > 50,
        "{decided} {sat} {unsat}"
    );
}

fn formula(text: &str) -> craft_bv::parse::Script {
    parse(text).unwrap()
}

const DISTINCT: &str = "(declare-const x (_ BitVec 8))(assert (distinct x x))";
const CROSSED: &str = "(declare-const x (_ BitVec 8))(declare-const y (_ BitVec 8))\
    (assert (bvult x y))(assert (bvult y x))";
const SOLVED: &str = "(declare-const x (_ BitVec 8))(assert (= (bvadd x #x05) #x07))";

fn proof_of(text: &str, encoding: Encoding) -> Proof {
    let f = formula(text);
    let mut sat = Fake::new();
    solve_certified(
        &f.arena,
        &f.assertions,
        &mut sat,
        Budget::UNLIMITED,
        &Job::default(),
        &Options {
            encoding,
            prop: None,
            ..Options::default()
        },
    )
    .unwrap()
    .proof
}

#[test]
fn the_words_say_what_was_checked() {
    for encoding in [Encoding::Own, Encoding::Proved] {
        // Rewriting alone: no proof, in every encoding.
        assert_eq!(proof_of(DISTINCT, encoding), Proof::Rewriting);
        assert_eq!(proof_of(SOLVED, encoding), Proof::None);
    }
    assert_eq!(proof_of(CROSSED, Encoding::Own), Proof::Clauses);
    assert_eq!(proof_of(CROSSED, Encoding::Proved), Proof::Formula);
    let words: Vec<&str> = [
        Proof::Rewriting,
        Proof::Unchecked,
        Proof::Clauses,
        Proof::Formula,
    ]
    .map(Proof::words)
    .to_vec();
    assert_eq!(
        words,
        [
            "by rewriting, no proof",
            "proof not checked",
            "proof checked from the clauses",
            "proof checked from the simplified formula",
        ]
    );
    // A solver that checks nothing never gets the stronger words.
    let f = formula(CROSSED);
    let mut sat = BatSolver::new();
    let r = solve_with(
        &f.arena,
        &f.assertions,
        &mut sat,
        Budget::UNLIMITED,
        &Job::default(),
        &Options::default(),
    )
    .unwrap();
    assert_eq!(r.proof, Proof::Unchecked);
}

#[test]
fn the_proved_clauses_refuse_the_abstraction_and_a_solver_without_proofs() {
    let f = formula(CROSSED);
    let mut fake = Fake::new();
    let with_abstraction = Options {
        abstraction: Some(Config::default()),
        encoding: Encoding::Proved,
        ..Options::default()
    };
    let encoding = Encoding::Proved;
    let e = solve_certified(
        &f.arena,
        &f.assertions,
        &mut fake,
        Budget::UNLIMITED,
        &Job::default(),
        &Options {
            encoding,
            ..with_abstraction
        },
    )
    .unwrap_err();
    assert_eq!(e.code(), &ABSTRACTION);
    let mut plain = BatSolver::new();
    let e = solve_with(
        &f.arena,
        &f.assertions,
        &mut plain,
        Budget::UNLIMITED,
        &Job::default(),
        &Options {
            encoding: Encoding::Proved,
            ..Options::default()
        },
    )
    .unwrap_err();
    assert_eq!(e.code(), &NOT_CERTIFIED);
    // The abstraction alone is still allowed, with the clauses of `blast.rs`.
    solve_certified(
        &f.arena,
        &f.assertions,
        &mut fake,
        Budget::UNLIMITED,
        &Job::default(),
        &Options {
            abstraction: Some(Config::default()),
            ..Options::default()
        },
    )
    .unwrap();
}

#[test]
fn a_proof_that_does_not_refute_the_store_is_refused() {
    let f = formula(CROSSED);
    let s = craft_bv::store::blast(&f.arena, &f.assertions).unwrap();
    let e = check_store(&s.gates, &s.roots, &b""[..]).unwrap_err();
    assert_eq!(e.code(), &PROOF);
    assert!(
        e.message.contains("without the empty clause"),
        "{}",
        e.message
    );
}

/// The engine with its proofs, when the shell has `CaDiCaL`.
#[test]
fn cadical_checks_a_proof_from_the_simplified_formula() {
    let Some(_) = std::env::var_os("SC_CADICAL") else {
        eprintln!("SC_CADICAL is not set: run this test in the shell `smt`");
        return;
    };
    for (text, encoding, want) in [
        (CROSSED, Encoding::Proved, Proof::Formula),
        (CROSSED, Encoding::Own, Proof::Clauses),
        (DISTINCT, Encoding::Proved, Proof::Rewriting),
        (SOLVED, Encoding::Proved, Proof::None),
    ] {
        let f = formula(text);
        let mut sat = craft_bv::cadical::Cadical::from_env(true).unwrap();
        let r = solve_certified(
            &f.arena,
            &f.assertions,
            &mut sat,
            Budget::UNLIMITED,
            &Job::default(),
            &Options {
                encoding,
                prop: None,
                ..Options::default()
            },
        )
        .unwrap();
        assert_eq!(r.proof, want, "{text} {encoding:?}");
        if encoding == Encoding::Proved && want == Proof::Formula {
            let p = r.stats.proved.unwrap();
            assert!(p.vars > 0 && p.clauses > 0);
        }
    }
    // Without the check, the answer is not claimed to be checked.
    let f = formula(CROSSED);
    let mut sat = craft_bv::cadical::Cadical::from_env(false).unwrap();
    let r = solve_certified(
        &f.arena,
        &f.assertions,
        &mut sat,
        Budget::UNLIMITED,
        &Job::default(),
        &Options {
            encoding: Encoding::Proved,
            prop: None,
            ..Options::default()
        },
    )
    .unwrap();
    assert_eq!(r.proof, Proof::Unchecked);
}
