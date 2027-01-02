//! The pass tests of `craft-logic` on case files: one test for each `tests/data/<pass>/<name>.aag`,
//! named by its path (`datatest-stable`, its own process because of the harness). Page "Writing
//! pass tests".
//!
//! A case file holds a `RUN:` line (the pass and its options: `strash`, `balance`,
//! `sop_balance`, `rewrite [-z]`, `resub [-K k] [-N n] [-z]`, `cofactor [-a i:level]... [-d d]
//! [-w w]`), the input as ASCII AIGER (read through
//! `craft-aiger`, no other text form) and either `CHECK` lines on the printed statistics (inputs,
//! outputs, ANDs, XORs, depth) or an `EXPECT-REF:` line that names the recorded output of the
//! published tool, compared node for node (`isomorphic`) or by function (`equivalent`). Every case
//! also gets a function check of the result against the input: the simulation of `craft-sim`
//! (exhaustive up to 16 inputs) and a proof by `craft-sat` on the miter.
//!
//! `cofactor` is the one pass here with input arrivals (`-a i:level`, input `i` at `level`) and
//! fault hooks: a `MUTATE:` line names a fault of `cofactor_in` (`cofactor.polarity`,
//! `cofactor.no_gain`, `cofactor.window`, `cofactor.earliest`). Its statistics add the level of
//! the latest output under the arrivals (`arrival`) and, for each input `-a` names, its readers
//! and the most gates between it and an output (`input i readers r height h`).
//!
//! `SC_BLESS=1` writes the `CHECK` lines of the current output into the file. Re-recording the
//! references is `craft_logic::parity::regenerate_cases` (the ignored tests that run ABC).

#![allow(
    unreachable_pub,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::needless_pass_by_value,
    reason = "test code; the harness gives the text by value"
)]

use std::fmt::Write as _;
use std::path::Path;

use craft_kernel::Job;
use craft_lit::{Case, Failure, Outcome, run_case};
use craft_logic::balance::balance_net;
use craft_logic::cofactor::cofactor_net;
use craft_logic::inc::IncAig;
use craft_logic::net::from_aig;
use craft_logic::parity::{equivalent, read_aig};
use craft_logic::resub::{ResubParams, resub_net};
use craft_logic::rwr::{RewriteParams, rewrite_net};
use craft_logic::sop_balance::sop_balance_net;
use craft_logic::{
    AigOps, BalanceParams, CofactorParams, Fanouts, Faults, Kind, Network, SopBalanceParams,
    Storage, depth, isomorphic,
};
use craft_sat::{BatSolver, Budget, Lit, SatResult, SatSolver, gates};
use datatest_stable::Utf8Path;

fn fail(code: &str, message: impl Into<String>) -> Failure {
    Failure {
        code: code.to_owned(),
        message: message.into(),
        bad_request: false,
    }
}

/// The faults of `cofactor_in` that a `MUTATE:` line names.
fn fault_of(name: &str) -> Option<Faults> {
    let mut f = Faults::default();
    match name {
        "cofactor.polarity" => f.cofactor_polarity_swapped = true,
        "cofactor.no_gain" => f.cofactor_no_gain = true,
        "cofactor.window" => f.cofactor_window_unbounded = true,
        "cofactor.earliest" => f.cofactor_earliest = true,
        _ => return None,
    }
    Some(f)
}

/// The arrivals of a `RUN:` line: each `-a i:level`.
fn arrivals(run: &str) -> Result<Vec<(u32, u32)>, Failure> {
    let words: Vec<&str> = run.split_whitespace().collect();
    let mut out = Vec::new();
    for (i, w) in words.iter().enumerate() {
        if *w != "-a" {
            continue;
        }
        let pair = words
            .get(i + 1)
            .and_then(|p| p.split_once(':'))
            .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
            .ok_or_else(|| fail("RUN", format!("`-a` needs `input:level` in `{run}`")))?;
        out.push(pair);
    }
    Ok(out)
}

/// The pass of a `RUN:` line, run on the input network with the faults of a `MUTATE:` line.
fn run_pass(run: &str, x: &IncAig, faults: Faults) -> Result<IncAig, Failure> {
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
    let net = |e: craft_logic::NetError| fail("NET", e.to_string());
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
        Some("cofactor") => {
            let params = CofactorParams {
                depth: number("-d", 16)?,
                window: number("-w", 64)? as usize,
                candidates: craft_logic::CANDIDATES,
            };
            Ok(cofactor_net(x, &arrivals(run)?, &params, faults).0)
        }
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

/// The statistics that the `CHECK` lines read; with arrivals, the lines of `cofactor` too.
fn stats(x: &IncAig, arrivals: &[(u32, u32)]) -> String {
    let y = x.cleanup_dangling();
    let ands = y.gates().filter(|(_, g)| g.kind == Kind::And).count();
    let xors = y.gates().count() - ands;
    let d = depth(&y);
    let mut out = format!(
        "inputs {}\noutputs {}\nands {ands}\nxors {xors}\ndepth {d}\n",
        y.num_inputs(),
        y.outputs().len()
    );
    if arrivals.is_empty() {
        return out;
    }
    let n = y.num_ids() as usize;
    let order = y.dfs();
    let longest = |start: &dyn Fn(u32) -> Option<u32>| -> u32 {
        let mut at: Vec<Option<u32>> = (0..n)
            .map(|v| start(u32::try_from(v).unwrap_or(0)))
            .collect();
        for &v in &order {
            if let Some(g) = y.gate_of(v) {
                at[v as usize] = g
                    .fanins
                    .iter()
                    .filter_map(|f| at[f.node() as usize])
                    .max()
                    .map(|l| l + 1);
            }
        }
        y.outputs()
            .iter()
            .filter_map(|o| at[o.node() as usize])
            .max()
            .unwrap_or(0)
    };
    let level_of = |v: u32| {
        (0..y.num_inputs())
            .find(|&i| y.input_node(i) == v)
            .map(|i| arrivals.iter().find(|a| a.0 == i).map_or(0, |a| a.1))
            .or((v == 0).then_some(0))
    };
    let _ = writeln!(out, "arrival {}", longest(&level_of));
    for &(i, _) in arrivals {
        let node = y.input_node(i);
        let readers = y.num_fanouts(node);
        let height = longest(&|v| (v == node).then_some(0));
        let _ = writeln!(out, "input {i} readers {readers} height {height}");
    }
    out
}

/// The proof by `craft-sat`: the miter of the two networks, one variable for each node, the
/// clauses of `craft_sat::gates`, asking that some output pair differs.
fn proved_equal(a: &IncAig, b: &IncAig) -> Result<(), String> {
    if a.num_inputs() != b.num_inputs() || a.outputs().len() != b.outputs().len() {
        return Err("the networks have different inputs or outputs".to_owned());
    }
    let mut s = BatSolver::new();
    let zero = s.new_var();
    s.add_clause(&[Lit::neg(zero)]);
    let inputs: Vec<_> = (0..a.num_inputs()).map(|_| s.new_var()).collect();
    let build = |x: &IncAig, s: &mut BatSolver| -> Vec<Lit> {
        let mut at: Vec<Option<craft_sat::Var>> = vec![None; x.num_nodes() as usize];
        at[0] = Some(zero);
        for (i, v) in inputs.iter().enumerate() {
            at[x.input(u32::try_from(i).unwrap_or(0)).node() as usize] = Some(*v);
        }
        let lit = |at: &[Option<craft_sat::Var>], l: craft_logic::LocalLit| {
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

/// The function check: the simulation of `craft-sim`, then the proof of `craft-sat`.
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
        let faults = match mutation {
            None => Faults::default(),
            Some(m) => fault_of(m).ok_or_else(|| Failure {
                bad_request: true,
                ..fail("RUN", format!("`MUTATE: {m}` names no fault of sc-logic"))
            })?,
        };
        let aig = craft_aiger::read(case.input.as_bytes(), "case").map_err(|ds| {
            fail(
                "AIGER",
                ds.first().map_or(String::new(), |d| d.message.clone()),
            )
        })?;
        let input = from_aig(&aig).map_err(|e| fail("NET", e.to_string()))?;
        let output = run_pass(&case.run, &input, faults)?;
        Ok(Outcome {
            printed: stats(&output, &arrivals(&case.run)?),
            function: same_function(&input, &output),
            reference: reference(&dir, case, &output),
        })
    };
    Ok(run_case(path.as_str(), &text, &run)?)
}

datatest_stable::harness! {
    { test = aag_case, root = "tests/data", pattern = r"^.*\.aag$" },
}
