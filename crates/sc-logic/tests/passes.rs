//! The pass tests of `sc-logic` on case files: one test for each `tests/data/<pass>/<name>.aag`,
//! named by its path (`datatest-stable`, its own process because of the harness). Page "Writing
//! pass tests".
//!
//! A case file holds a `RUN:` line (the pass and its options: `strash`, `balance`,
//! `rewrite [-z]`, `resub [-K k] [-N n] [-z]`), the input as ASCII AIGER (read through
//! `sc-aiger`, no other text form) and either `CHECK` lines on the printed statistics (inputs,
//! outputs, ANDs, XORs, depth) or an `EXPECT-REF:` line that names the recorded output of the
//! published tool, compared node for node (`isomorphic`) or by function (`equivalent`). Every case
//! also gets a function check of the result against the input: the simulation of `sc-sim`
//! (exhaustive up to 16 inputs) and a proof by `sc-sat` on the miter.
//!
//! `SC_BLESS=1` writes the `CHECK` lines of the current output into the file. Re-recording the
//! references is `sc_logic::parity::regenerate_cases` (the ignored tests that run ABC).

#![allow(
    unreachable_pub,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::needless_pass_by_value,
    reason = "test code; the harness gives the text by value"
)]

use std::path::Path;

use datatest_stable::Utf8Path;
use sc_kernel::Job;
use sc_lit::{Case, Failure, Outcome, run_case};
use sc_logic::balance::balance_net;
use sc_logic::inc::IncAig;
use sc_logic::net::from_aig;
use sc_logic::parity::{equivalent, read_aig};
use sc_logic::resub::{ResubParams, resub_net};
use sc_logic::rwr::{RewriteParams, rewrite_net};
use sc_logic::sop_balance::sop_balance_net;
use sc_logic::{BalanceParams, Kind, SopBalanceParams, depth, isomorphic};
use sc_sat::{BatSolver, Budget, Lit, SatResult, SatSolver, gates};

fn fail(code: &str, message: impl Into<String>) -> Failure {
    Failure {
        code: code.to_owned(),
        message: message.into(),
        bad_request: false,
    }
}

/// The pass of a `RUN:` line, run on the input network.
fn run_pass(run: &str, x: &IncAig) -> Result<IncAig, Failure> {
    let words: Vec<&str> = run.split_whitespace().collect();
    let zeros = words.contains(&"-z");
    let number = |flag: &str, default: u32| -> Result<u32, Failure> {
        match words.iter().position(|w| *w == flag) {
            None => Ok(default),
            Some(i) => words
                .get(i + 1)
                .and_then(|n| n.parse().ok())
                .ok_or_else(|| fail("RUN", format!("`{flag}` needs a number in `{run}`"))),
        }
    };
    let net = |e: sc_logic::NetError| fail("NET", e.to_string());
    match words.first().copied() {
        Some("strash") => Ok(x.clone()),
        Some("balance") => Ok(balance_net(x, BalanceParams::default())),
        Some("sop_balance") => Ok(sop_balance_net(x, &SopBalanceParams::default())),
        Some("rewrite") => Ok(rewrite_net(
            x.clone(),
            RewriteParams {
                update_level: true,
                use_zeros: zeros,
            },
        )
        .0),
        Some("resub") => {
            let p = ResubParams::new(number("-K", 8)?, number("-N", 1)?);
            Ok(resub_net(x.clone(), if zeros { p.zeros() } else { p })
                .map_err(net)?
                .0)
        }
        _ => Err(fail(
            "RUN",
            format!("`{run}` is none of strash, balance, sop_balance, rewrite, resub"),
        )),
    }
}

/// The statistics that the `CHECK` lines read.
fn stats(x: &IncAig) -> String {
    let y = x.cleanup_dangling();
    let ands = y.gates().filter(|(_, g)| g.kind == Kind::And).count();
    let xors = y.gates().count() - ands;
    let d = depth(&y);
    format!(
        "inputs {}\noutputs {}\nands {ands}\nxors {xors}\ndepth {d}\n",
        y.num_inputs(),
        y.outputs().len()
    )
}

/// The proof by `sc-sat`: the miter of the two networks, one variable for each node, the
/// clauses of `sc_sat::gates`, asking that some output pair differs.
fn proved_equal(a: &IncAig, b: &IncAig) -> Result<(), String> {
    if a.num_inputs() != b.num_inputs() || a.outputs().len() != b.outputs().len() {
        return Err("the networks have different inputs or outputs".to_owned());
    }
    let mut s = BatSolver::new();
    let zero = s.new_var();
    s.add_clause(&[Lit::neg(zero)]);
    let inputs: Vec<_> = (0..a.num_inputs()).map(|_| s.new_var()).collect();
    let build = |x: &IncAig, s: &mut BatSolver| -> Vec<Lit> {
        let mut at: Vec<Option<sc_sat::Var>> = vec![None; x.num_nodes() as usize];
        at[0] = Some(zero);
        for (i, v) in inputs.iter().enumerate() {
            at[x.input(u32::try_from(i).unwrap_or(0)).node() as usize] = Some(*v);
        }
        let lit = |at: &[Option<sc_sat::Var>], l: sc_logic::LocalLit| {
            let v = at[l.node() as usize].expect("a gate reads an earlier node");
            if l.is_compl() {
                Lit::neg(v)
            } else {
                Lit::pos(v)
            }
        };
        for (n, g) in x.gates() {
            let out = s.new_var();
            let (p, q) = (lit(&at, g.fanins[0]), lit(&at, g.fanins[1]));
            match g.kind {
                Kind::And => gates::add_and(s, Lit::pos(out), p, q),
                Kind::Xor => gates::add_xor(s, Lit::pos(out), p, q),
            }
            at[n as usize] = Some(out);
        }
        x.outputs().iter().map(|o| lit(&at, *o)).collect()
    };
    let (oa, ob) = (build(a, &mut s), build(b, &mut s));
    let mut diffs = Vec::new();
    for (p, q) in oa.iter().zip(&ob) {
        let d = s.new_var();
        gates::add_xor(&mut s, Lit::pos(d), *p, *q);
        diffs.push(Lit::pos(d));
    }
    s.add_clause(&diffs);
    match s.solve(&[], Budget::conflicts(1_000_000), &Job::default()) {
        Ok(SatResult::Unsat(_)) => Ok(()),
        Ok(SatResult::Sat(_)) => Err("some output differs (a model of the miter)".to_owned()),
        Ok(SatResult::Exhausted) => Err("the proof ran out of conflicts".to_owned()),
        Err(d) => Err(d.message),
    }
}

/// The function check: the simulation of `sc-sim`, then the proof of `sc-sat`.
fn same_function(before: &IncAig, after: &IncAig) -> Result<(), String> {
    match equivalent(before, after)? {
        (true, _) => {}
        (false, _) => return Err("an output has another function (simulation)".to_owned()),
    }
    proved_equal(before, after)
}

fn reference(dir: &Path, case: &Case, mine: &IncAig) -> Result<(), String> {
    let Some(r) = &case.reference else {
        return Ok(());
    };
    let file = dir.join(&r.file);
    let theirs = from_aig(&read_aig(&file)?).map_err(|e| format!("{}: {e}", r.file))?;
    match r.compare.as_str() {
        "isomorphic" if isomorphic(mine, &theirs) => Ok(()),
        "isomorphic" => Err(format!(
            "not the same network as {}: {} gates against {}",
            r.file,
            mine.cleanup_dangling().num_gates(),
            theirs.num_gates()
        )),
        "equivalent" => match equivalent(mine, &theirs)? {
            (true, _) => Ok(()),
            (false, _) => Err(format!("an output differs from {}", r.file)),
        },
        other => Err(format!("`{other}` is not isomorphic or equivalent")),
    }
}

fn aag_case(path: &Utf8Path, text: String) -> datatest_stable::Result<()> {
    let dir = path
        .parent()
        .map_or_else(|| Path::new(".").to_owned(), |p| p.as_std_path().to_owned());
    let run = |case: &Case, mutation: Option<&str>| -> Result<Outcome, Failure> {
        if let Some(m) = mutation {
            return Err(Failure {
                bad_request: true,
                ..fail(
                    "RUN",
                    format!("sc-logic has no fault hook, so `MUTATE: {m}` names nothing"),
                )
            });
        }
        let aig = sc_aiger::read(case.input.as_bytes(), "case").map_err(|ds| {
            fail(
                "AIGER",
                ds.first().map_or(String::new(), |d| d.message.clone()),
            )
        })?;
        let input = from_aig(&aig).map_err(|e| fail("NET", e.to_string()))?;
        let output = run_pass(&case.run, &input)?;
        Ok(Outcome {
            printed: stats(&output),
            function: same_function(&input, &output),
            reference: reference(&dir, case, &output),
        })
    };
    Ok(run_case(path.as_str(), &text, &run)?)
}

datatest_stable::harness! {
    { test = aag_case, root = "tests/data", pattern = r"^.*\.aag$" },
}
