//! `sc-bv FILE [--no-proof] [--no-prop | --prop-only] [--abstract] [--abstract-from=N]
//! [--value-divisor=N] [--eager] [--together] [--max-rounds=N]`: decides one SMT-LIB 2 file.
//!
//! `--abstract` refines wide products, quotients and remainders by lemmas; the options from
//! `--abstract-from` on are its settings.
//!
//! `--write-cnf=PATH` writes the clauses of the first call of the solver to `PATH` and does not
//! solve them.
//!
//! `--no-prop` leaves out the local search before the circuits. `--prop-only` runs the local
//! search alone, with limits `--props=N` and `--updates=N` (default: those of the solver), and
//! prints `sat` or `unknown`.
//!
//! The answer is printed before its proof is checked. A line `; proof checked` follows when the
//! checker accepted the proof, and a line of counts ends the output.

use std::process::ExitCode;

use sc_bv::abstraction::Config;
use sc_bv::cadical::{Cadical, Certified};
use sc_bv::eval::eval;
use sc_bv::simplify::simplify;
use sc_bv::sls::search;
use sc_bv::solve::PREPROP;
use sc_bv::{Answer, Bv, Options, parse, solve_with};
use sc_kernel::Job;
use sc_sat::Budget;

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (flags, files): (Vec<_>, Vec<_>) = args.iter().partition(|a| a.starts_with("--"));
    let [file] = files[..] else {
        return Err("usage: sc-bv FILE [--no-proof] [--no-prop | --prop-only]".into());
    };
    let mut limits = PREPROP;
    let (mut no_proof, mut no_prop, mut prop_only) = (false, false, false);
    let (mut cfg, mut refine) = (Config::default(), false);
    let mut dump: Option<std::path::PathBuf> = None;
    for f in &flags {
        match f.as_str() {
            "--no-proof" => no_proof = true,
            "--no-prop" => no_prop = true,
            "--prop-only" => prop_only = true,
            "--abstract" => refine = true,
            "--eager" => cfg.eager = true,
            "--together" => cfg.together = true,
            _ => match f.split_once('=') {
                Some(("--write-cnf", p)) => dump = Some(p.into()),
                Some(("--props", n)) => limits.props = n.parse().map_err(|_| format!("bad {f}"))?,
                Some(("--updates", n)) => {
                    limits.updates = n.parse().map_err(|_| format!("bad {f}"))?;
                }
                Some(("--abstract-from", n)) => {
                    cfg.min_width = n.parse().map_err(|_| format!("bad {f}"))?;
                }
                Some(("--value-divisor", n)) => {
                    cfg.value_divisor = n.parse().map_err(|_| format!("bad {f}"))?;
                }
                Some(("--max-rounds", n)) => {
                    cfg.max_rounds = n.parse().map_err(|_| format!("bad {f}"))?;
                }
                _ => return Err(format!("unknown option {f}")),
            },
        }
    }
    let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
    let s = parse::parse(&text).map_err(|e| format!("{file}: {e}"))?;
    if prop_only {
        let r = simplify(&s.arena, &s.assertions);
        let found = search(&r.arena, &r.assertions, limits, 1).map(|mut v| {
            r.complete(&mut v);
            v
        });
        let ok = found.is_some_and(|v| eval(&s.arena, &s.assertions, &v).iter().all(Bv::is_one));
        println!("{}", if ok { "sat" } else { "unknown" });
        return Ok(());
    }
    let mut sat = Cadical::from_env(!no_proof)
        .ok_or("SC_CADICAL and SC_LRAT_TRIM are not set; use the shell `smt`")?;
    if let Some(p) = dump {
        sat.dump_to(p);
    }
    sat.on_answer(|sat| println!("{}", if sat { "sat-unchecked" } else { "unsat" }));
    let r = solve_with(
        &s.arena,
        &s.assertions,
        &mut sat,
        Budget::UNLIMITED,
        &Job::default(),
        &Options {
            abstraction: refine.then_some(cfg),
            prop: (!no_prop).then_some(limits),
            ..Options::default()
        },
    )
    .map_err(|e| format!("{e:?}"))?;
    match r.answer {
        Answer::Sat(_) => println!("sat"),
        Answer::Unsat { by_rewriting: true } => println!("unsat\n; by rewriting"),
        Answer::Unsat { .. } if sat.proof_checked() => println!("; proof checked"),
        Answer::Unsat { .. } => println!("; proof not checked"),
        Answer::Unknown => println!("unknown"),
    }
    println!(
        "; {:?} solver {:.3} s checker {:.3} s",
        r.stats, sat.solver_cpu, sat.checker_cpu
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
