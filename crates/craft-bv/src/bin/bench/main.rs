//! `bench`: the measurements of `craft-bv`. The scores are CPU seconds of the whole process tree of
//! a solver, never wall time, because the box is shared. Run it in the shell `smt`:
//!
//! ```text
//! cargo build --release -p craft-bv --bins
//! cargo run --release -p craft-bv --bin bench -- gen DIR [--seed N]
//! cargo run --release -p craft-bv --bin bench -- run --solver craft-bv --set DIR --timeout 5 \
//!     --jobs 4 --out FILE.jsonl
//! cargo run --release -p craft-bv --bin bench -- compare A.jsonl B.jsonl
//! cargo run --release -p craft-bv --bin bench -- import DIR
//! cargo run --release -p craft-bv --bin bench -- sample DIR OUT --count 250 --seed 1
//! cargo run --release -p craft-bv --bin bench -- fuzz --count 3000 --seed 1
//! cargo run --release -p craft-bv --bin bench -- sat --seeds 5 DIR...
//! ```
//!
//! The commands `gen`, `run`, `compare`, `import`, `sample`, `sat` and `fuzz` are for people;
//! `one` is the supervisor that `run` starts for each file.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::disallowed_methods,
    reason = "a benchmark tool: counts become seconds, wall time only guards against hangs"
)]

mod args;
mod families;
mod fuzz;
mod import;
mod one;
mod procfs;
mod report;
mod run;
mod sample;
mod sat;
mod suite;
mod terms;

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: bench gen|run|compare|import|sample|fuzz|one ...");
        return ExitCode::from(2);
    }
    let cmd = args.remove(0);
    let r = match cmd.as_str() {
        "gen" => suite::main(&args),
        "run" => run::main(&args),
        "compare" => report::compare_main(&args),
        "sat" => sat::main(&args),
        "sample" => sample::main(&args),
        "import" => import::main(&args),
        "fuzz" => fuzz::main(&args),
        "one" => one::main(&args),
        _ => Err(format!("unknown command {cmd}")),
    };
    match r {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}
