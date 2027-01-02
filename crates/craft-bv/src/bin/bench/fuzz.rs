//! `bench fuzz`: random formulas answered by craft-bv and by Bitwuzla and Z3, with many queries
//! for each reference process (`push` and `pop`).

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use craft_bv::cadical::Cadical;
use craft_bv::eval::eval;
use craft_bv::generate::random;
use craft_bv::parse::parse;
use craft_bv::print::{body, script};
use craft_bv::{Answer, Bv, Encoding, Options, Proof, solve, solve_certified};
use craft_core::rng::{mix, step};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};

use crate::args::Args;

/// Conflicts that craft-bv may use for a formula; a formula that needs more is skipped.
const CONFLICTS: u64 = 20_000;
const QUERY_MS: u64 = 1500;

/// A reference solver as a process that reads commands from a pipe.
struct Reference {
    name: &'static str,
    program: std::path::PathBuf,
    args: &'static [&'static str],
    io: Option<(Child, ChildStdin, ChildStdout)>,
    pub(crate) restarts: u32,
}

impl Reference {
    fn new(name: &'static str, var: &str, args: &'static [&'static str]) -> Result<Self, String> {
        let program = std::env::var_os(var)
            .map(std::path::PathBuf::from)
            .ok_or(format!("{var} is not set; use the shell `smt`"))?;
        Ok(Self {
            name,
            program,
            args,
            io: None,
            restarts: 0,
        })
    }

    fn start(&mut self) -> Result<(), String> {
        let mut c = Command::new(&self.program)
            .args(self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", self.name))?;
        let (i, o) = (c.stdin.take(), c.stdout.take());
        let (Some(i), Some(o)) = (i, o) else {
            return Err("no pipes".into());
        };
        self.io = Some((c, i, o));
        self.send("(set-logic QF_BV)\n")
    }

    fn send(&mut self, text: &str) -> Result<(), String> {
        let (_, i, _) = self.io.as_mut().ok_or("not started")?;
        i.write_all(text.as_bytes())
            .and_then(|()| i.flush())
            .map_err(|e| format!("{}: {e}", self.name))
    }

    fn stop(&mut self) {
        if let Some((mut c, ..)) = self.io.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// One line of the answer, or `None` when it took too long and the process was killed.
    fn line(&mut self) -> Result<Option<String>, String> {
        let mut buf = Vec::new();
        loop {
            let (_, _, o) = self.io.as_mut().ok_or("not started")?;
            let mut fds = [PollFd::new(o.as_fd(), PollFlags::POLLIN)];
            let t = PollTimeout::try_from(QUERY_MS).map_err(|e| e.to_string())?;
            let n = poll(&mut fds, t).map_err(|e| e.to_string())?;
            if n == 0 {
                self.stop();
                self.restarts += 1;
                return Ok(None);
            }
            let mut chunk = [0u8; 256];
            let k = o.read(&mut chunk).map_err(|e| e.to_string())?;
            if k == 0 {
                return Err(format!("{} closed its output", self.name));
            }
            buf.extend_from_slice(&chunk[..k]);
            if let Some(at) = buf.iter().position(|&b| b == b'\n') {
                return Ok(Some(String::from_utf8_lossy(&buf[..at]).trim().to_owned()));
            }
        }
    }

    /// Sends a query. Its answer is read by [`Reference::answer`], so that the solvers work at the same
    /// time.
    fn ask(&mut self, formula_body: &str) -> Result<(), String> {
        if self.io.is_none() {
            self.start()?;
        }
        self.send(&format!("(push 1)\n{formula_body}(check-sat)\n(pop 1)\n"))
    }

    /// `sat`, `unsat`, or `None` for a query that timed out or that the solver did not decide.
    fn answer(&mut self) -> Result<Option<bool>, String> {
        match self.line()?.as_deref() {
            Some("sat") => Ok(Some(true)),
            Some("unsat") => Ok(Some(false)),
            None | Some("unknown") => Ok(None),
            Some(other) => Err(format!("{} said `{other}`", self.name)),
        }
    }
}

/// `None` when the answers agree, else a description. An answer of `None` is a query that a
/// solver did not decide, and is not compared.
pub(crate) fn disagreement(answers: &[(&str, Option<bool>)]) -> Option<String> {
    let known: Vec<&(&str, Option<bool>)> = answers.iter().filter(|a| a.1.is_some()).collect();
    if known.windows(2).all(|w| w[0].1 == w[1].1) {
        return None;
    }
    let show = |a: &Option<bool>| match a {
        Some(true) => "sat",
        Some(false) => "unsat",
        None => "-",
    };
    Some(
        answers
            .iter()
            .map(|(n, a)| format!("{n} {}", show(a)))
            .collect::<Vec<_>>()
            .join(", "),
    )
}

/// The parameters of query number `i`: widths up to 64, most of them small.
fn shape(state: &mut u64) -> (u32, u32, usize) {
    const WIDTHS: [u32; 18] = [1, 2, 3, 4, 5, 6, 7, 8, 8, 9, 12, 16, 16, 24, 32, 33, 48, 64];
    let w = WIDTHS[(step(state) % WIDTHS.len() as u64) as usize];
    let vars = 1 + (step(state) % 4) as u32;
    let cap = if w > 16 { 10 } else { 24 };
    (w, vars, 3 + (step(state) % cap) as usize)
}

/// craft-bv on a formula: in process without proofs, or with `CaDiCaL` and the proofs of `encoding`.
fn ask_ours(
    parsed: &craft_bv::parse::Script,
    encoding: Option<Encoding>,
) -> Result<Result<craft_bv::Outcome, craft_api::diag::Diagnostic>, String> {
    let budget = Budget {
        conflicts: Some(CONFLICTS),
    };
    Ok(match encoding {
        None => solve(
            &parsed.arena,
            &parsed.assertions,
            &mut BatSolver::new(),
            budget,
            &Job::default(),
        ),
        Some(encoding) => {
            let mut engine =
                Cadical::from_env(true).ok_or("SC_CADICAL is not set; use the shell `smt`")?;
            solve_certified(
                &parsed.arena,
                &parsed.assertions,
                &mut engine,
                budget,
                &Job::default(),
                &Options {
                    encoding,
                    ..Options::default()
                },
            )
        }
    })
}

/// An `unsat` of a proved encoding is either by rewriting or checked from the formula.
fn claim_holds(o: &craft_bv::Outcome, encoding: Option<Encoding>) -> bool {
    match (&o.answer, encoding) {
        (Answer::Unsat { .. }, Some(_)) => matches!(o.proof, Proof::Rewriting | Proof::Formula),
        _ => true,
    }
}

pub(crate) fn main(args: &[String]) -> Result<bool, String> {
    let a = Args::new(args, &["count", "seed", "fault", "encoding"])?;
    // `own` (the default) is the solver in process without proofs. `proved` runs `CaDiCaL` with
    // proofs on the proved clauses.
    let encoding = match a.get("encoding") {
        None | Some("own") => None,
        Some("proved") => Some(Encoding::Proved),
        Some(e) => return Err(format!("--encoding {e}: use own or proved")),
    };
    let count: u64 = a.num("count", 3000)?;
    let seed: u64 = a.num("seed", 1)?;
    // A test of the fuzzer: every n-th answer of craft-bv is turned around.
    let fault: u64 = a.num("fault", 0)?;
    let mut refs = [
        Reference::new("bitwuzla", "SC_BITWUZLA", &[])?,
        Reference::new("z3", "SC_Z3", &["-in", "-smt2"])?,
    ];
    let mut state = mix(seed);
    let (mut bad, mut skipped, mut sat, mut unsat) = (0u32, 0u64, 0u64, 0u64);
    for i in 0..count {
        let qseed = seed.wrapping_mul(1_000_003).wrapping_add(i);
        let (w, vars, terms) = shape(&mut state);
        let f = random(qseed, w, vars, terms);
        let text = script(&f.arena, &f.assertions, None);
        let parsed = parse(&text).map_err(|e| {
            format!("query {i}: our printer wrote a script that we cannot read: {e}\n{text}")
        })?;
        // The printer must keep the meaning.
        let vals: Vec<Bv> = f
            .arena
            .vars()
            .iter()
            .map(|&(_, w)| {
                let limbs = (0..w.div_ceil(64)).map(|_| step(&mut state)).collect();
                Bv::from_limbs(w, limbs)
            })
            .collect();
        if eval(&f.arena, &f.assertions, &vals) != eval(&parsed.arena, &parsed.assertions, &vals) {
            bad += 1;
            println!("FAIL printer: seed {qseed} width {w} vars {vars} terms {terms}\n{text}");
            continue;
        }
        let fb = body(&f.arena, &f.assertions);
        for r in &mut refs {
            r.ask(&fb)?;
        }
        let result = ask_ours(&parsed, encoding)?;
        let ours = match result {
            Ok(o) => {
                let claimed = claim_holds(&o, encoding);
                if !claimed {
                    bad += 1;
                    println!(
                        "FAIL claim ({}): seed {qseed} width {w} vars {vars} terms {terms}\n{text}",
                        o.proof.words()
                    );
                }
                match o.answer {
                    Answer::Sat(_) => Some(true),
                    Answer::Unsat { .. } => Some(false),
                    Answer::Unknown => None,
                }
            }
            Err(e) => {
                for r in &mut refs {
                    r.answer()?;
                }
                bad += 1;
                println!(
                    "FAIL craft-bv error {e:?}: seed {qseed} width {w} vars {vars} terms {terms}\n{text}"
                );
                continue;
            }
        };
        let ours = if fault > 0 && (i + 1) % fault == 0 {
            ours.map(|b| !b)
        } else {
            ours
        };
        let mut answers = vec![("craft-bv", ours)];
        for r in &mut refs {
            answers.push((r.name, r.answer()?));
        }
        if let Some(d) = disagreement(&answers) {
            bad += 1;
            println!(
                "FAIL disagreement ({d}): seed {qseed} width {w} vars {vars} terms {terms}\n{text}"
            );
        } else if answers.iter().all(|a| a.1.is_none()) {
            skipped += 1;
        } else if answers.iter().any(|a| a.1 == Some(true)) {
            sat += 1;
        } else {
            unsat += 1;
        }
    }
    for r in &mut refs {
        r.stop();
    }
    println!(
        "{count} formulas, seed {seed}: {sat} sat, {unsat} unsat, {skipped} undecided by all, {bad} failures, reference restarts (timeouts): bitwuzla {}, z3 {}",
        refs[0].restarts, refs[1].restarts
    );
    Ok(bad == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disagreement_is_found_and_an_undecided_answer_is_not_one() {
        let agree = [("a", Some(true)), ("b", Some(true)), ("c", None)];
        assert_eq!(disagreement(&agree), None);
        let differ = [("a", Some(true)), ("b", None), ("c", Some(false))];
        assert_eq!(
            disagreement(&differ).as_deref(),
            Some("a sat, b -, c unsat")
        );
        assert_eq!(disagreement(&[("a", None), ("b", None)]), None);
    }
}
