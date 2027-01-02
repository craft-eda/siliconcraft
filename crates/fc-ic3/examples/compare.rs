//! By hand, not in CI: runs `fc-ic3` on an AIGER file and, when the tools of the `synth` or
//! `ref` shell are set, compares with rIC3 and checks the certificate with certifaiger.
//!
//! `./dev .#synth cargo run -p fc-ic3 --example compare -- model.aag [out-dir]`
//!
//! It prints the verdict, the counts of queries and frames, and writes `model.aag` (as our
//! writer prints it) and `witness.aag` to `out-dir`. With `SC_RIC3` it runs `ric3 check model
//! ic3` and prints its last lines; with `SC_EQUIV_TOOLS` it prints where the certifaiger
//! `check` script is from the manifest and the command to run.

#![allow(clippy::expect_used, reason = "a tool for hand use: a failure ends it")]

use std::path::PathBuf;
use std::process::Command;

use fc_ic3::{Config, check, witness};
use fc_ts::{Outcome, Proof, Ts};
use sc_kernel::Job;
use sc_sat::BatSolver;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(path) = args.get(1) else {
        eprintln!("usage: compare model.aag [out-dir]");
        std::process::exit(2);
    };
    let dir = PathBuf::from(args.get(2).map_or(".", String::as_str));
    let data = std::fs::read(path).expect("read the model");
    let aig = sc_aiger::read(&data, path).expect("parse the model");
    let (ts, _) = Ts::from_aig(&aig).expect("a transition system");
    let cfg = Config::default();
    let (out, rep) = check(&ts, &cfg, BatSolver::new, &Job::default()).expect("the engine");
    match &out {
        Outcome::Holds(Proof::Invariant(inv)) => {
            println!("holds, invariant of {} clauses", inv.clauses.len());
            let w = witness(&ts, 0, inv).expect("a witness");
            let model = dir.join("model.aag");
            let wit = dir.join("witness.aag");
            for (p, t) in [(&model, &ts), (&wit, &w)] {
                let a = t.to_aig().expect("an AIGER form");
                let bytes = sc_aiger::write(&a, sc_aiger::Format::Ascii).expect("write");
                std::fs::write(p, bytes).expect("write the file");
            }
            println!("certificate: {} {}", model.display(), wit.display());
        }
        Outcome::Fails(t) => println!("fails, {} cycles", t.cycles()),
        other => println!("{other:?}"),
    }
    println!(
        "queries {} conflicts {} frames {} {:?}",
        rep.queries, rep.conflicts, rep.frames, rep.statistic
    );
    if let Ok(ric3) = std::env::var("SC_RIC3") {
        let bin = PathBuf::from(&ric3);
        let bin = if bin.is_dir() {
            bin.join("bin/ric3")
        } else {
            bin
        };
        match Command::new(bin).args(["check", path, "ic3"]).output() {
            Ok(o) => {
                let text = String::from_utf8_lossy(&o.stdout);
                for l in text.lines().rev().take(6).collect::<Vec<_>>().iter().rev() {
                    println!("rIC3: {l}");
                }
            }
            Err(e) => println!("rIC3 not run: {e}"),
        }
    }
    if let Ok(m) = std::env::var("SC_EQUIV_TOOLS") {
        println!("certifaiger: see the `check` entry of {m}; run it with model.aag witness.aag");
    }
}
