//! `bench one`: runs one solver on one file and prints one JSON line.
//!
//! The solver runs in its own process group. The CPU time of its whole tree is polled from
//! `/proc`, and the tree is killed when it passes the limit. A wall-clock limit only guards
//! against a hang, and a run that it ends is reported as `guard`, not as a timeout. The
//! proof checker of craft-bv (a thread of its process) is not counted and not limited by the CPU limit.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use craft_bv::cadical::children_cpu;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

use crate::args::Args;
use crate::procfs::tree_cpu;
use crate::report::{Detail, Rec, family_of};

/// The thread that checks proofs; its time is reported apart.
const CHECKER: &str = craft_bv::cadical::CHECK_THREAD;
const POLL: Duration = Duration::from_millis(20);

/// The solvers of the benchmark.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Solver {
    ScBv,
    Bitwuzla,
    Z3,
}

impl Solver {
    pub(crate) fn parse(s: &str) -> Result<Self, String> {
        match s {
            "craft-bv" => Ok(Self::ScBv),
            "bitwuzla" => Ok(Self::Bitwuzla),
            "z3" => Ok(Self::Z3),
            _ => Err(format!("unknown solver {s}; use craft-bv, bitwuzla or z3")),
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::ScBv => "craft-bv",
            Self::Bitwuzla => "bitwuzla",
            Self::Z3 => "z3",
        }
    }
}

fn env_path(k: &str) -> Result<PathBuf, String> {
    std::env::var_os(k)
        .map(PathBuf::from)
        .ok_or(format!("{k} is not set; use the shell `smt`"))
}

/// The program and arguments of a solver on a file.
/// `flags` are the options of craft-bv, separated by spaces.
pub(crate) fn command(
    s: Solver,
    file: &Path,
    scbv: Option<&str>,
    flags: Option<&str>,
) -> Result<Command, String> {
    let mut c = match s {
        Solver::ScBv => {
            let p = match scbv {
                Some(p) => PathBuf::from(p),
                None => std::env::current_exe()
                    .map_err(|e| e.to_string())?
                    .with_file_name("craft-bv"),
            };
            if !p.exists() {
                return Err(format!(
                    "{} does not exist; build it with `cargo build --release -p craft-bv --bins`",
                    p.display()
                ));
            }
            let mut c = Command::new(p);
            c.args(flags.unwrap_or_default().split_whitespace());
            c
        }
        Solver::Bitwuzla => Command::new(env_path("SC_BITWUZLA")?),
        Solver::Z3 => {
            let mut c = Command::new(env_path("SC_Z3")?);
            c.arg("-smt2");
            c
        }
    };
    c.arg(file);
    Ok(c)
}

/// The `:status` of a file.
pub(crate) fn status_of(text: &str) -> Option<bool> {
    let at = text.find(":status")? + ":status".len();
    let word: String = text[at..]
        .trim_start()
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect();
    match word.as_str() {
        "sat" => Some(true),
        "unsat" => Some(false),
        _ => None,
    }
}

/// What the output of a solver says.
#[derive(Debug, PartialEq)]
pub(crate) struct Parsed {
    pub(crate) answer: Option<&'static str>,
    pub(crate) checked: Option<bool>,
    pub(crate) check_cpu: f64,
    /// The calls of the SAT solver, from the line of counts of craft-bv.
    pub(crate) runs: Option<u64>,
    pub(crate) detail: Detail,
}

/// Reads the output of a solver.
pub(crate) fn parse_output(s: Solver, out: &str) -> Parsed {
    let lines: Vec<&str> = out.lines().map(str::trim).collect();
    let has = |x: &str| lines.contains(&x);
    let first = lines.iter().copied().find(|l| !l.is_empty());
    let mut p = Parsed {
        answer: None,
        checked: None,
        check_cpu: 0.0,
        runs: None,
        detail: Detail::default(),
    };
    if s == Solver::ScBv {
        // `sat-unchecked` and `unsat` come before the check of the model and of the proof.
        if has("sat") {
            p.answer = Some("sat");
            p.checked = Some(true);
        } else if has("unsat") {
            p.answer = Some("unsat");
            for (line, name) in [
                ("; by rewriting, no proof", "rewriting"),
                ("; proof not checked", "unchecked"),
                ("; proof checked from the clauses", "clauses"),
                ("; proof checked from the simplified formula", "formula"),
            ] {
                if has(line) {
                    p.detail.proof = Some(name.to_owned());
                }
            }
            p.checked = Some(matches!(
                p.detail.proof.as_deref(),
                Some("rewriting" | "clauses" | "formula")
            ));
        } else if has("unknown") {
            p.answer = Some("unknown");
        }
        p.check_cpu = lines
            .iter()
            .find_map(|l| {
                let rest = l.split(" checker ").nth(1)?;
                rest.split_ascii_whitespace().next()?.parse().ok()
            })
            .unwrap_or(0.0);
        let after = |l: &str, key: &str| -> Option<f64> {
            let rest = l.split(key).nth(1)?;
            rest.split_ascii_whitespace().next()?.parse().ok()
        };
        for l in &lines {
            if let Some(rest) = l.strip_prefix("; clauses own:") {
                p.detail.own = Some([
                    after(rest, "vars ").unwrap_or(0.0) as u64,
                    after(rest, "clauses ").unwrap_or(0.0) as u64,
                ]);
            } else if let Some(rest) = l.strip_prefix("; clauses proved:") {
                p.detail.proved = Some([
                    after(rest, "vars ").unwrap_or(0.0) as u64,
                    after(rest, "clauses ").unwrap_or(0.0) as u64,
                ]);
                p.detail.build = after(rest, "build ");
                p.detail.proved_check = after(rest, "check ");
            }
        }
        p.runs = lines.iter().find_map(|l| {
            let rest = l.split(" runs: ").nth(1)?;
            rest.split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse()
                .ok()
        });
    } else {
        p.answer = match first {
            Some("sat") => Some("sat"),
            Some("unsat") => Some("unsat"),
            Some("unknown") => Some("unknown"),
            _ => None,
        };
    }
    p
}

fn read_all(mut f: impl Read) -> String {
    let mut s = String::new();
    let _ = f.read_to_string(&mut s);
    s
}

/// Runs a solver on a file.
pub(crate) fn run_one(
    solver: Solver,
    file: &Path,
    limit: f64,
    wall_limit: f64,
    scbv: Option<&str>,
    flags: Option<&str>,
) -> Result<Rec, String> {
    let name = file
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("bad file name")?
        .to_owned();
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let status = status_of(&text);
    let mut c = command(solver, file, scbv, flags)?;
    let parent = std::os::unix::process::parent_id();
    let start = Instant::now();
    let mut child = std::os::unix::process::CommandExt::process_group(&mut c, 0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", solver.name()))?;
    let pgid = Pid::from_raw(child.id().cast_signed());
    let skip = (solver == Solver::ScBv).then_some(CHECKER);
    let (mut killed, mut over, mut last) = (None::<&str>, 0u32, 0.0f64);
    let exit = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        last = tree_cpu(child.id(), skip);
        // Two polls in a row: the seconds of a solver that has just ended are in the totals
        // of its parent for a moment.
        over = if last > limit { over + 1 } else { 0 };
        let gone = std::os::unix::process::parent_id() != parent;
        if over >= 2 {
            killed = Some("timeout");
        } else if start.elapsed().as_secs_f64() > wall_limit || gone {
            killed = Some("guard");
        }
        if killed.is_some() {
            let _ = killpg(pgid, Signal::SIGKILL);
            break child.wait().map_err(|e| e.to_string())?;
        }
        std::thread::sleep(POLL);
    };
    let wall = start.elapsed().as_secs_f64();
    let out = child.stdout.take().map(read_all).unwrap_or_default();
    let err = child.stderr.take().map(read_all).unwrap_or_default();
    let p = parse_output(solver, &out);
    let total = children_cpu();
    let cpu = (total - p.check_cpu)
        .max(0.0)
        .max(if killed.is_some() { last } else { 0.0 });
    let mut rec = Rec {
        name: name.clone(),
        family: family_of(&name),
        solver: solver.name().into(),
        answer: "error".into(),
        cpu,
        check_cpu: p.check_cpu,
        checked: p.checked,
        timeout_s: limit,
        status,
        wall,
        failure: None,
        cpus: vec![cpu],
        runs: p.runs,
        detail: p.detail,
    };
    let first_err = |m: &str| {
        err.lines()
            .chain(out.lines())
            .find(|l| !l.trim().is_empty())
            .map_or_else(|| m.to_owned(), |l| format!("{m}: {l}"))
    };
    match (killed, p.answer) {
        (Some("guard"), _) => "guard".clone_into(&mut rec.answer),
        (_, Some(a @ ("sat" | "unsat"))) if cpu <= limit => a.clone_into(&mut rec.answer),
        (_, Some("unknown")) => "unknown".clone_into(&mut rec.answer),
        (Some(_), _) | (_, Some(_)) => "timeout".clone_into(&mut rec.answer),
        (None, None) => {
            rec.failure = Some(first_err(&format!("no answer, {exit}")));
        }
    }
    if rec.answer == "unknown" && solver == Solver::ScBv {
        rec.failure = Some("craft-bv answered unknown without a budget".into());
    }
    if rec.decided() {
        if let Some(st) = status
            && st != (rec.answer == "sat")
        {
            rec.failure = Some(format!(
                "wrong answer {}, the file says :status {}",
                rec.answer,
                if st { "sat" } else { "unsat" }
            ));
        }
        if solver == Solver::ScBv && rec.answer == "unsat" && rec.checked != Some(true) {
            rec.failure = Some("unsat from the SAT solver without a checked proof".into());
        }
        if !exit.success() {
            rec.failure = Some(first_err(&format!("answered, then ended with {exit}")));
        }
    }
    Ok(rec)
}

pub(crate) fn main(args: &[String]) -> Result<bool, String> {
    let a = Args::new(args, &["solver", "timeout", "wall", "craft-bv", "flags"])?;
    let [file] = &a.plain[..] else {
        return Err("usage: bench one --solver S --timeout T [--wall W] FILE".into());
    };
    let limit: f64 = a.num("timeout", 5.0)?;
    let rec = run_one(
        Solver::parse(a.need("solver")?)?,
        Path::new(file),
        limit,
        a.num("wall", 20.0 * limit + 60.0)?,
        a.get("craft-bv"),
        a.get("flags"),
    )?;
    println!("{}", rec.to_json());
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_is_read_from_the_info_line() {
        assert_eq!(status_of("(set-info :status sat)"), Some(true));
        assert_eq!(status_of("(set-info :status unsat)\n"), Some(false));
        assert_eq!(status_of("(set-info :status unknown)"), None);
        assert_eq!(status_of("(assert true)"), None);
    }

    #[test]
    fn the_output_of_sc_bv_tells_a_checked_proof_from_an_unchecked_one() {
        let counts = "; Stats { } solver 0.120 s checker 0.450 s";
        let ok = parse_output(
            Solver::ScBv,
            &format!("unsat\n; proof checked from the clauses\n{counts}\n"),
        );
        assert_eq!(ok.answer, Some("unsat"));
        assert_eq!(ok.checked, Some(true));
        assert!((ok.check_cpu - 0.45).abs() < 1e-9);
        let bad = parse_output(
            Solver::ScBv,
            &format!("unsat\n; proof not checked\n{counts}\n"),
        );
        assert_eq!(bad.checked, Some(false));
        let by_rewriting = parse_output(Solver::ScBv, "unsat\n; by rewriting, no proof\n; Stats");
        assert_eq!(by_rewriting.checked, Some(true));
        // The answer of the SAT solver alone is not yet an answer.
        let early = parse_output(Solver::ScBv, "sat-unchecked\n");
        assert_eq!(early.answer, None);
        assert_eq!(
            parse_output(Solver::ScBv, "sat-unchecked\nsat\n").answer,
            Some("sat")
        );
        assert_eq!(parse_output(Solver::Z3, "sat\n").answer, Some("sat"));
        assert_eq!(parse_output(Solver::Z3, "(error \"x\")\n").answer, None);
    }

    #[test]
    fn the_proof_and_the_sizes_are_read_from_the_output() {
        let out = "unsat\nunsat\n; proof checked from the simplified formula\n\
                   ; clauses own: vars 60 clauses 134\n\
                   ; clauses proved: vars 33 clauses 93 build 0.0120 s solver 0.5 s check 0.2500 s\n";
        let p = parse_output(Solver::ScBv, out);
        assert_eq!(p.detail.proof.as_deref(), Some("formula"));
        assert_eq!(p.checked, Some(true));
        assert_eq!(p.detail.own, Some([60, 134]));
        assert_eq!(p.detail.proved, Some([33, 93]));
        assert_eq!(p.detail.build, Some(0.012));
        assert_eq!(p.detail.proved_check, Some(0.25));
        let by_rewriting = parse_output(Solver::ScBv, "unsat\n; by rewriting, no proof\n");
        assert_eq!(by_rewriting.detail.proof.as_deref(), Some("rewriting"));
        let unchecked = parse_output(Solver::ScBv, "unsat\n; proof not checked\n");
        assert_eq!(unchecked.checked, Some(false));
    }

    #[test]
    fn the_calls_of_the_sat_solver_are_read_from_the_counts() {
        let line = "; Stats { nodes: 9, vars: 4, runs: 13, refined: R } solver 0.1 s checker 0.2 s";
        assert_eq!(
            parse_output(Solver::ScBv, &format!("sat\n{line}\n")).runs,
            Some(13)
        );
        assert_eq!(parse_output(Solver::ScBv, "sat\n").runs, None);
    }
}
