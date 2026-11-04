//! The rIC3 stage: runs the pinned rIC3 model checker through the `Runner` on `model.aig` and
//! reads its answer.
//!
//! rIC3 is an untrusted search engine. Its IC3 engine (`ric3 check <model> --cert <file> ic3`)
//! checks every bad of the model at once: without `--prop` it joins all bads into one before the
//! search and builds the certificate from the full model, so the certificate of an `UNSAT`
//! answer claims every bad \[@ric3-repo\]. For `SAT` the same file holds a witness of the
//! AIGER format that names the failing bad. Nothing here decides: the caller hands the
//! certificate to certifaiger and the witness to the trace check.
//!
//! The answer is the one line rIC3 prints on standard output (`UNSAT`, `SAT` or `UNKNOWN`);
//! its log, which goes to standard output too, is turned off. Standard error (a panic message)
//! is kept in a file next to the model. Cost: one process run and
//! one pass over the captured output.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_equiv_aig::{Aig, Trace};

use crate::codes::{EQV0009, EQV0010, EQV0014, EQV0015};
use crate::runner::{Capture, Invocation, Limits, Runner, StopReason, Tool};

/// Standard output of rIC3 is one word; more than this is not its output.
const STDOUT_CAP: usize = 4 << 10;

/// What rIC3 answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Every bad is unreachable; the certificate file holds the claimed invariant.
    Unsat,
    /// A bad is reachable; the certificate file holds a witness.
    Sat,
    /// No result (a limit of the engine).
    Unknown,
}

impl Answer {
    /// The word rIC3 prints, in lower case.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unsat => "unsat",
            Self::Sat => "sat",
            Self::Unknown => "unknown",
        }
    }
}

/// One run of rIC3.
#[derive(Debug, Clone, PartialEq)]
pub struct Ric3Run {
    /// The answer, or why there is none: `EQV0010` (stopped at a limit), `EQV0015`
    /// (cancelled), `EQV0009` (an exit other than 0 or a signal), `EQV0014` (output that is not
    /// one answer, or cut at its cap).
    pub answer: Result<Answer, Diagnostic>,
    /// Wall time of the process.
    pub wall: Duration,
    /// Peak resident memory of the process tree, if known.
    pub peak_rss_bytes: Option<u64>,
}

/// The arguments of one run on `model` that writes its certificate or witness to `cert`: the
/// IC3 engine on every bad, without the terminal display.
#[must_use]
pub fn invocation(model: &Path, cert: &Path) -> Vec<OsString> {
    vec![
        "check".into(),
        model.as_os_str().to_owned(),
        "--cert".into(),
        cert.as_os_str().to_owned(),
        "--ui".into(),
        "false".into(),
        "ic3".into(),
    ]
}

/// Reads the answer from the exit status and standard output of one run.
///
/// # Errors
///
/// The text of the reason: an exit status other than 0, a signal, or an output that is not
/// exactly one of the three words on one line.
pub fn judge(exit: Option<i32>, stdout: &[u8]) -> Result<Answer, (bool, String)> {
    match exit {
        Some(0) => {}
        Some(code) => return Err((true, format!("rIC3 exited with status {code}"))),
        None => return Err((true, "rIC3 was killed by a signal".to_owned())),
    }
    let text = String::from_utf8_lossy(stdout);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    match lines.as_slice() {
        ["UNSAT"] => Ok(Answer::Unsat),
        ["SAT"] => Ok(Answer::Sat),
        ["UNKNOWN"] => Ok(Answer::Unknown),
        _ => {
            let first = lines.first().map_or("", |l| l.trim());
            let shown: String = first.chars().take(80).collect();
            Err((
                false,
                format!(
                    "rIC3 printed {} lines on standard output, not one answer (first: `{shown}`)",
                    lines.len()
                ),
            ))
        }
    }
}

/// The witness of rIC3 in the shape of `aig`, the model it was given.
///
/// rIC3 drops the inputs that feed nothing before it searches (its reader keeps every latch,
/// the bads and the fan-in cones of both, after a structural hashing), and its witness lists
/// the inputs it kept, in order. When a step has fewer values than `aig` has inputs, the
/// values are given to the inputs in the fan-in cones of the bads and of the latches of `aig`,
/// in order, and every other input gets 0: such an input reaches nothing, so its value does not
/// matter. Nothing here is trusted; the trace check replays the result on the model file.
/// Cost: one pass over the gates of `aig` and one over the trace.
///
/// # Errors
///
/// The text of the reason when the widths fit neither the inputs of `aig` nor those of the
/// cones.
pub fn fit_trace(aig: &Aig, trace: Trace) -> Result<Trace, String> {
    let n_in = aig.num_inputs();
    let width = trace.steps.first().map_or(n_in, Vec::len);
    if trace.init.len() != aig.latches().len() {
        return Err(format!(
            "it has {} latch values, the model {} latches",
            trace.init.len(),
            aig.latches().len()
        ));
    }
    if width == n_in {
        return Ok(trace);
    }
    let mut live = vec![false; aig.num_vars() as usize + 1];
    let mut mark = |v: u32| {
        if let Some(m) = live.get_mut(v as usize) {
            *m = true;
        }
    };
    for (_, b) in aig.bads() {
        mark(b.var());
    }
    for l in aig.latches() {
        mark(l.var);
        mark(l.next.var());
    }
    let ands: Vec<(u32, sc_equiv_aig::Lit, sc_equiv_aig::Lit)> = aig.ands().collect();
    for (v, x, y) in ands.iter().rev() {
        if live.get(*v as usize).copied().unwrap_or(false) {
            for f in [x.var(), y.var()] {
                if let Some(m) = live.get_mut(f as usize) {
                    *m = true;
                }
            }
        }
    }
    let used: Vec<bool> = aig
        .inputs()
        .map(|(_, v)| live.get(v as usize).copied().unwrap_or(false))
        .collect();
    let n_used = used.iter().filter(|u| **u).count();
    if width != n_used {
        return Err(format!(
            "a step has {width} input values, the model {n_in} inputs of which {n_used} feed \
             something"
        ));
    }
    let steps = trace
        .steps
        .into_iter()
        .map(|step| {
            let mut vals = step.into_iter();
            used.iter()
                .map(|u| {
                    if *u {
                        vals.next().unwrap_or(false)
                    } else {
                        false
                    }
                })
                .collect()
        })
        .collect();
    Ok(Trace {
        init: trace.init,
        steps,
    })
}

fn stop_text(why: StopReason, limits: &Limits) -> (String, sc_api::diag::Code) {
    match why {
        StopReason::Time => (
            format!(
                "the time limit of {:?}, a share of the hang guard `equiv.time_s`",
                limits.time
            ),
            EQV0010,
        ),
        StopReason::Memory => (
            format!("the memory limit of {} bytes", limits.memory_bytes),
            EQV0010,
        ),
        StopReason::Cancelled => ("a cancellation".to_owned(), EQV0015),
    }
}

/// Runs rIC3 on `model`, with its certificate or witness in `cert` and its standard error
/// in `log`. The file `cert` is removed first, so a file there after the run is the one of this
/// run. The time and memory of the process are kept also when it gives no answer.
///
/// # Errors
///
/// `EQV0008` from the runner when the tool is unavailable.
/// `EQV0018` from the runner when the memory limit is unsupported.
pub fn run(
    runner: &dyn Runner,
    model: &Path,
    cert: &Path,
    log: &Path,
    limits: &Limits,
) -> Result<Ric3Run, Diagnostic> {
    let abs = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| p.to_owned());
    let (model, cert, log) = (abs(model), abs(cert), abs(log));
    let _ = std::fs::remove_file(&cert);
    let cwd = cert
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_owned);
    let inv = Invocation {
        tool: Tool::Ric3,
        args: invocation(&model, &cert),
        // rIC3 prints its log on standard output, next to the answer: with the log off the
        // output is the answer alone. Without the variable it sets a level of its own.
        env: vec![(OsString::from("RUST_LOG"), OsString::from("off"))],
        cwd,
        stdout: Capture::Memory {
            cap_bytes: STDOUT_CAP,
        },
        stderr: Capture::File(log),
    };
    let res = runner.run(&inv, limits)?;
    let answer = if let Some(why) = res.stopped {
        let (what, code) = stop_text(why, limits);
        Err(Diagnostic::new(code, format!("rIC3 was stopped at {what}")))
    } else if res.truncated {
        Err(Diagnostic::new(
            EQV0014,
            format!(
                "the output of rIC3 is not recognised: standard output was cut at {STDOUT_CAP} bytes"
            ),
        ))
    } else {
        judge(res.exit, &res.stdout).map_err(|(exit, why)| {
            if exit {
                Diagnostic::new(EQV0009, why)
            } else {
                Diagnostic::new(
                    EQV0014,
                    format!("the output of rIC3 is not recognised: {why}"),
                )
            }
        })
    };
    Ok(Ric3Run {
        answer,
        wall: res.wall,
        peak_rss_bytes: res.peak_rss_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn judge_reads_the_three_answers() {
        assert_eq!(judge(Some(0), b"UNSAT\n"), Ok(Answer::Unsat));
        assert_eq!(judge(Some(0), b"SAT\n"), Ok(Answer::Sat));
        assert_eq!(judge(Some(0), b"\nUNKNOWN\n\n"), Ok(Answer::Unknown));
    }

    #[test]
    fn judge_refuses_anything_else() {
        let e = judge(Some(0), b"").unwrap_err();
        assert_eq!(
            e,
            (
                false,
                "rIC3 printed 0 lines on standard output, not one answer (first: ``)".to_owned()
            )
        );
        let e = judge(Some(0), b"UNSAT\nSAT\n").unwrap_err();
        assert!(!e.0 && e.1.contains("2 lines"), "{e:?}");
        let e = judge(Some(0), b"unsat\n").unwrap_err();
        assert!(!e.0 && e.1.contains("`unsat`"), "{e:?}");
        // The answer of a run that failed never counts.
        assert_eq!(
            judge(Some(134), b"UNSAT\n"),
            Err((true, "rIC3 exited with status 134".to_owned()))
        );
        assert_eq!(
            judge(None, b"UNSAT\n"),
            Err((true, "rIC3 was killed by a signal".to_owned()))
        );
    }

    /// Inputs 0 and 2 feed the bad, input 1 feeds nothing; one free latch.
    #[allow(clippy::many_single_char_names, reason = "a small hand-built graph")]
    fn model() -> Aig {
        let mut b = Aig::builder();
        let a = b.input("a");
        let _dead = b.input("dead");
        let c = b.input("c");
        let l = b.latch("l", sc_equiv_aig::Init::Free);
        let q = b.latch_lit(l);
        b.set_next(l, a);
        let g = b.and(q, c);
        b.bad("b", g);
        b.finish().unwrap()
    }

    #[test]
    fn fit_trace_fills_the_inputs_that_feed_nothing() {
        let t = Trace {
            init: vec![true],
            steps: vec![vec![true, true], vec![false, true]],
        };
        let f = fit_trace(&model(), t).unwrap();
        assert_eq!(f.steps, [vec![true, false, true], vec![false, false, true]]);
        assert_eq!(f.init, [true]);
        // A full trace stays as it is.
        let full = Trace {
            init: vec![false],
            steps: vec![vec![true, true, true]],
        };
        assert_eq!(fit_trace(&model(), full.clone()).unwrap(), full);
    }

    #[test]
    fn fit_trace_refuses_other_widths() {
        let e = fit_trace(
            &model(),
            Trace {
                init: vec![true],
                steps: vec![vec![true]],
            },
        )
        .unwrap_err();
        assert_eq!(
            e,
            "a step has 1 input values, the model 3 inputs of which 2 feed something"
        );
        let e = fit_trace(
            &model(),
            Trace {
                init: vec![],
                steps: vec![vec![true, true, true]],
            },
        )
        .unwrap_err();
        assert_eq!(e, "it has 0 latch values, the model 1 latches");
    }

    #[test]
    fn invocation_runs_ic3_on_every_bad() {
        let args = invocation(Path::new("/r/model.aig"), Path::new("/r/witness.aig"));
        let args: Vec<&str> = args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                "check",
                "/r/model.aig",
                "--cert",
                "/r/witness.aig",
                "--ui",
                "false",
                "ic3"
            ]
        );
        assert!(!args.contains(&"--prop"));
    }
}
