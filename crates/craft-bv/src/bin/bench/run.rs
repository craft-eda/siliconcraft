//! `bench run`: runs a solver on every file of a set, `--jobs` at a time, one `bench one`
//! process for each file. One thread polls the processes.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::args::Args;
use crate::one::Solver;
use crate::procfs::load;
use crate::report::{Rec, family_of, summary};

struct Running {
    child: Child,
    job: usize,
    start: Instant,
}

/// The record of a run whose supervisor did not report.
fn lost(name: &str, solver: Solver, limit: f64, why: String) -> Rec {
    Rec {
        name: name.into(),
        family: family_of(name),
        solver: solver.name().into(),
        answer: "error".into(),
        cpu: 0.0,
        check_cpu: 0.0,
        checked: None,
        timeout_s: limit,
        status: None,
        wall: 0.0,
        failure: Some(why),
        cpus: Vec::new(),
        runs: None,
        detail: crate::report::Detail::default(),
    }
}

/// The record of the median score of the repeats of a file.
pub(crate) fn median(mut reps: Vec<Rec>) -> Rec {
    reps.sort_by(|a, b| a.score().total_cmp(&b.score()));
    let cpus: Vec<f64> = reps.iter().map(|r| r.cpu).collect();
    let answers: Vec<String> = reps
        .iter()
        .filter(|r| r.decided())
        .map(|r| r.answer.clone())
        .collect();
    let failure = reps.iter().find_map(|r| r.failure.clone());
    let mut m = reps.swap_remove(reps.len() / 2);
    m.failure = failure;
    if answers.windows(2).any(|w| w[0] != w[1]) {
        m.failure = Some(format!("the repeats disagree: {answers:?}"));
    }
    m.cpus = cpus;
    m
}

/// What `run` does for each file.
struct Plan {
    exe: PathBuf,
    files: Vec<PathBuf>,
    names: Vec<String>,
    solver: Solver,
    limit: f64,
    wall: f64,
    scbv: Option<String>,
    flags: Option<String>,
}

impl Plan {
    fn spawn(&self, job: usize) -> Result<Running, String> {
        let mut c = Command::new(&self.exe);
        c.args(["one", "--solver", self.solver.name(), "--timeout"])
            .arg(self.limit.to_string())
            .args(["--wall", &self.wall.to_string()]);
        if let Some(p) = &self.scbv {
            c.args(["--sc-bv", p]);
        }
        if let Some(f) = &self.flags {
            c.args(["--flags", f]);
        }
        let child = c
            .arg(&self.files[job])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start bench one: {e}"))?;
        Ok(Running {
            child,
            job,
            start: Instant::now(),
        })
    }

    /// The record that a finished supervisor wrote.
    fn record(&self, mut r: Running, ended: Option<std::process::ExitStatus>) -> Rec {
        let (mut stdout, mut stderr) = (String::new(), String::new());
        if let Some(mut s) = r.child.stdout.take() {
            let _ = s.read_to_string(&mut stdout);
        }
        if let Some(mut s) = r.child.stderr.take() {
            let _ = s.read_to_string(&mut stderr);
        }
        stdout
            .lines()
            .last()
            .and_then(|l| serde_json::from_str(l).ok())
            .and_then(|v| Rec::from_json(&v))
            .unwrap_or_else(|| {
                lost(
                    &self.names[r.job],
                    self.solver,
                    self.limit,
                    format!("bench one gave no record ({ended:?}): {}", stderr.trim()),
                )
            })
    }

    /// Runs every job, `jobs` at a time, and returns the records of each file.
    fn run(&self, jobs: usize, queue: &[usize]) -> Result<Vec<Vec<Rec>>, String> {
        let mut results: Vec<Vec<Rec>> = vec![Vec::new(); self.files.len()];
        let (mut next, mut done, t0) = (0, 0, Instant::now());
        let mut running: Vec<Running> = Vec::new();
        while next < queue.len() || !running.is_empty() {
            while running.len() < jobs && next < queue.len() {
                running.push(self.spawn(queue[next])?);
                next += 1;
            }
            let mut i = 0;
            while i < running.len() {
                let r = &mut running[i];
                let ended = if r.start.elapsed().as_secs_f64() > self.wall + 60.0 {
                    let _ = r.child.kill();
                    let _ = r.child.wait();
                    None
                } else {
                    match r.child.try_wait() {
                        Ok(None) => {
                            i += 1;
                            continue;
                        }
                        Ok(Some(s)) => Some(s),
                        Err(_) => None,
                    }
                };
                let r = running.swap_remove(i);
                let job = r.job;
                results[job].push(self.record(r, ended));
                done += 1;
                if done % 25 == 0 {
                    eprintln!(
                        "{done}/{} files, {:.0} s",
                        queue.len(),
                        t0.elapsed().as_secs_f64()
                    );
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Ok(results)
    }
}

fn list(set: &Path, only: Option<&str>) -> Result<Vec<PathBuf>, String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(set)
        .map_err(|e| format!("{}: {e}", set.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "smt2"))
        .filter(|p| {
            only.is_none_or(|o| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.contains(o))
            })
        })
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!("no .smt2 files in {}", set.display()));
    }
    Ok(files)
}

pub(crate) fn main(args: &[String]) -> Result<bool, String> {
    let a = Args::new(
        args,
        &[
            "solver", "set", "timeout", "jobs", "out", "repeat", "wall", "craft-bv", "only",
            "flags",
        ],
    )?;
    let solver = Solver::parse(a.need("solver")?)?;
    let set = PathBuf::from(a.need("set")?);
    let limit: f64 = a.num("timeout", 5.0)?;
    let jobs: usize = a.num("jobs", 4)?;
    let repeat: usize = a.num("repeat", 1)?.max(1);
    let out = a.need("out")?;
    let files = list(&set, a.get("only"))?;
    let names = files
        .iter()
        .map(|f| {
            f.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("?")
                .to_owned()
        })
        .collect();
    let plan = Plan {
        exe: std::env::current_exe().map_err(|e| e.to_string())?,
        names,
        solver,
        limit,
        wall: a.num("wall", 20.0 * limit + 60.0)?,
        scbv: a.get("craft-bv").map(str::to_owned),
        flags: a.get("flags").map(str::to_owned),
        files,
    };
    // Repeats are whole passes, so that a change of load between them spreads over the files.
    let queue: Vec<usize> = (0..repeat).flat_map(|_| 0..plan.files.len()).collect();
    let (load_before, t0) = (load(), Instant::now());
    let recs: Vec<Rec> = plan.run(jobs, &queue)?.into_iter().map(median).collect();
    let mut text = String::new();
    for r in &recs {
        text.push_str(&r.to_json().to_string());
        text.push('\n');
    }
    std::fs::write(out, text).map_err(|e| format!("{out}: {e}"))?;
    print!("{}", summary(&recs));
    println!(
        "solver {}  set {}  jobs {jobs}  repeat {repeat}  load {load_before} -> {}  wall {:.0} s",
        solver.name(),
        set.display(),
        load(),
        t0.elapsed().as_secs_f64()
    );
    let failed = recs.iter().any(|r| r.failure.is_some());
    if failed {
        eprintln!("FAILED: see the FAILURE lines above");
    }
    Ok(!failed)
}
