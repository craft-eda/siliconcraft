//! `craft-bv FILE [--no-proof] [--no-prop | --prop-only] [--abstract] [--abstract-from=N]
//! [--value-divisor=N] [--eager] [--together] [--max-rounds=N] [--proved]`:
//! decides one SMT-LIB 2 file.
//!
//! `--proved` solves the proved clauses of `craft-blast` for the simplified formula, and the proof is
//! checked from the simplified formula on. It refuses `--abstract`.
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
//! The answer is printed before its proof is checked. For `unsat` one line says what backs it:
//! `; by rewriting, no proof`, `; proof not checked`, `; proof checked from the clauses` or
//! `; proof checked from the simplified formula`. Lines `; clauses own:` and `; clauses proved:`
//! give the size of the clauses that a call had, and a line of counts ends the output.

use std::process::ExitCode;

use craft_bv::abstraction::Config;
use craft_bv::cadical::Cadical;
use craft_bv::eval::eval;
use craft_bv::simplify::simplify;
use craft_bv::sls::search;
use craft_bv::solve::PREPROP;
use craft_bv::{Answer, Bv, Encoding, Options, parse, solve_certified};
use craft_kernel::Job;
use craft_sat::{Budget, SatSolver};

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (flags, files): (Vec<_>, Vec<_>) = args.iter().partition(|a| a.starts_with("--"));
    let [file] = files[..] else {
        return Err("usage: craft-bv FILE [--no-proof] [--no-prop | --prop-only]".into());
    };
    let mut limits = PREPROP;
    let (mut no_proof, mut no_prop, mut prop_only) = (false, false, false);
    let (mut cfg, mut refine) = (Config::default(), false);
    let mut encoding = Encoding::Own;
    let mut dump: Option<std::path::PathBuf> = None;
    for f in &flags {
        match f.as_str() {
            "--no-proof" => no_proof = true,
            "--no-prop" => no_prop = true,
            "--prop-only" => prop_only = true,
            "--abstract" => refine = true,
            "--proved" => encoding = Encoding::Proved,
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
    let mut sat =
        Cadical::from_env(!no_proof).ok_or("SC_CADICAL is not set; use the shell `smt`")?;
    if let Some(p) = dump {
        sat.dump_to(p);
    }
    sat.on_answer(|sat| println!("{}", if sat { "sat-unchecked" } else { "unsat" }));
    let r = solve_certified(
        &s.arena,
        &s.assertions,
        &mut sat,
        Budget::UNLIMITED,
        &Job::default(),
        &Options {
            abstraction: refine.then_some(cfg),
            prop: (!no_prop).then_some(limits),
            encoding,
            ..Options::default()
        },
    )
    .map_err(|e| format!("{e:?}"))?;
    match r.answer {
        Answer::Sat(_) => println!("sat"),
        Answer::Unsat { by_rewriting: true } => println!("unsat\n; {}", r.proof.words()),
        Answer::Unsat { .. } => println!("; {}", r.proof.words()),
        Answer::Unknown => println!("unknown"),
    }
    if sat.num_vars() > 0 {
        println!(
            "; clauses own: vars {} clauses {}",
            sat.num_vars(),
            sat.clauses()
        );
    }
    if let Some(p) = r.stats.proved {
        println!(
            "; clauses proved: vars {} clauses {} build {:.4} s solver {:.4} s check {:.4} s",
            p.vars,
            p.clauses,
            p.build.as_secs_f64(),
            p.solver.as_secs_f64(),
            p.check.as_secs_f64()
        );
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
