//! By hand, not in CI: an outside judge for many proofs. For systems of the generator of
//! `fc-oracle` and for larger ones made here, it runs the engine, writes the model and the
//! witness of each proof and gives them to the `check` script of certifaiger.
//!
//! `./dev .#synth cargo run -p fc-ic3 --example certificates -- <check> <dir> <from> <to> [gip]`
//!
//! `<check>` is the path of the script (`tools.certifaiger.path` in the manifest
//! `SC_EQUIV_TOOLS`), the numbers are a range of seeds, and `gip` runs the engine on `GipSAT`. A system whose initial values are
//! literals has no AIGER form and is counted apart. Each proof is checked as the engine gives
//! it, and once more with the assumptions as clauses, which depend on inputs. A refusal is
//! printed, and the exit code is then 1.

#![allow(
    clippy::expect_used,
    clippy::cast_possible_truncation,
    reason = "a tool for hand use: a failure ends it, and the counts are small"
)]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use fc_ic3::{Config, Limits, SolverKind, check, check_invariant, witness};
use fc_oracle::{Rng, generate};
use fc_ts::{Init, Invariant, Lit, Outcome, Proof, Ts, TsBuilder};
use sc_aiger::{Format, write};
use sc_kernel::Job;
use sc_sat::BatSolver;

/// Several saturating counters that an input enables, with a shift register that an assumption
/// keeps at 0, in one system of 30 to 120 registers. Bad: a counter above its top, or a bit of
/// the shift register. About one in four has no assumption and fails.
fn large(seed: u64) -> Ts {
    let mut rng = Rng::new(seed);
    let (counters, width, shift) = (rng.range(2, 8), rng.range(3, 6), rng.range(20, 70));
    let regs = counters * width + shift;
    let mut b = TsBuilder::new(counters + 1, regs);
    let mut bad = Lit::FALSE;
    for c in 0..counters {
        let bits: Vec<Lit> = (0..width).map(|i| b.reg(c * width + i)).collect();
        let top = rng.range(2, (1 << width) - 2);
        let equals = |b: &mut TsBuilder, k: u32| {
            bits.iter()
                .enumerate()
                .fold(Lit::TRUE, |a, (i, &x)| b.and(a, x.not_if(k >> i & 1 == 0)))
        };
        let at_top = equals(&mut b, top);
        let enable = b.input(c);
        let mut carry = b.and(enable, !at_top);
        for (i, &x) in bits.iter().enumerate() {
            let next = b.xor(x, carry);
            b.set_next(c * width + i as u32, next);
            carry = b.and(x, carry);
        }
        let over = equals(&mut b, top + 1);
        bad = b.or(bad, over);
    }
    let first = counters * width;
    let data = b.input(counters);
    b.set_next(first, data);
    for i in 1..shift {
        let prev = b.reg(first + i - 1);
        b.set_next(first + i, prev);
    }
    let last = b.reg(first + shift - 1);
    bad = b.or(bad, last);
    if rng.chance(75) {
        b.assume(!data);
    } else {
        b.set_init(first, Init::Free);
    }
    b.safety(bad);
    b.build().expect("a valid system")
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (solver, args) = match args.split_last() {
        Some((last, rest)) if last == "gip" => (SolverKind::Gip, rest),
        _ => (SolverKind::Bat, &args[..]),
    };
    let [_, tool, dir, from, to] = args else {
        eprintln!("usage: certificates check-script dir from to [gip]");
        std::process::exit(2);
    };
    let (from, to): (u64, u64) = (from.parse().expect("from"), to.parse().expect("to"));
    let (model, wit) = (
        Path::new(dir).join("model.aag"),
        Path::new(dir).join("witness.aag"),
    );
    let mut systems = Vec::new();
    for seed in from..to {
        let g = generate(seed);
        systems.push((format!("{:?}", g.family), seed, g.ts));
        if seed % 8 == 0 {
            systems.push(("large".to_owned(), seed, large(seed)));
        }
    }
    let job = Job::default();
    // Accepted, accepted with the assumptions, no proof, no AIGER form, refused.
    let mut counts: BTreeMap<String, [u32; 5]> = BTreeMap::new();
    for (family, seed, ts) in systems {
        let count = counts.entry(family.clone()).or_default();
        for k in 0..ts.safety().len() {
            if !ts.init_is_cube() {
                count[3] += 1;
                continue;
            }
            let cfg = Config {
                property: k as u32,
                seed,
                solver,
                limits: Limits {
                    max_queries: Some(200_000),
                    ..Limits::default()
                },
                ..Config::default()
            };
            let (out, _) = check(&ts, &cfg, BatSolver::new, &job).expect("the engine");
            let Outcome::Holds(Proof::Invariant(inv)) = out else {
                count[2] += 1;
                continue;
            };
            let mut aig = ts.to_aig().expect("an AIGER form");
            aig.bad = vec![aig.bad[k]];
            aig.justice.clear();
            aig.fairness.clear();
            aig.symbols.clear();
            let mut wider = Invariant {
                clauses: inv.clauses.clone(),
            };
            wider
                .clauses
                .extend(ts.assumptions().iter().map(|&a| vec![a]));
            for (i, inv) in [inv, wider].iter().enumerate() {
                if i == 1 && ts.assumptions().is_empty() {
                    continue;
                }
                check_invariant(&ts, k as u32, inv, &BatSolver::new, &job).expect("our check");
                let w = witness(&ts, k as u32, inv).expect("a witness");
                let w = w.to_aig().expect("an AIGER form");
                for (path, a) in [(&model, &aig), (&wit, &w)] {
                    let bytes = write(a, Format::Ascii).expect("write");
                    std::fs::write(path, bytes).expect("write the file");
                }
                let o = Command::new(tool)
                    .args([&model, &wit])
                    .output()
                    .expect("run the tool");
                if o.status.success()
                    && String::from_utf8_lossy(&o.stdout).contains("valid witness")
                {
                    count[i] += 1;
                } else {
                    count[4] += 1;
                    let text = String::from_utf8_lossy(&o.stdout).into_owned()
                        + &String::from_utf8_lossy(&o.stderr);
                    println!("REFUSED {family} seed {seed} property {k} variant {i}: {text}");
                }
            }
        }
    }
    println!("accepted, with assumptions, no proof, no AIGER form, refused:");
    let mut refused = 0;
    for (family, c) in counts {
        println!("{family}: {c:?}");
        refused += c[4];
    }
    std::process::exit(i32::from(refused > 0));
}
