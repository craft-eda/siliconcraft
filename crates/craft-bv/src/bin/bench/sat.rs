//! `bench sat`: runs `CaDiCaL` on CNF files with several seeds and sums CPU seconds and
//! conflicts. The sets are folders of files with the same names, so that the clauses of two
//! encoders of one formula are compared file by file.
//!
//! ```text
//! bench sat --cap 30 --seeds 5 --first 1 --jobs 8 --opt --shrink=0 --only NAMES --out FILE.jsonl DIR...
//! ```
//!
//! `--first` is the first seed and `--only` a file with the names (without `.cnf`) to run.
//! A run that uses its CPU limit counts with the limit, and its conflicts are those that the
//! solver reported when the limit stopped it (or 0).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::args::Args;

/// One run of the solver.
#[derive(Clone, Debug)]
struct Run {
    set: usize,
    file: String,
    seed: u32,
    /// 10, 20, or 0 for no answer.
    code: i32,
    cpu: f64,
    conflicts: u64,
}

/// The number after `key` in the statistics of `CaDiCaL`.
fn stat(out: &str, key: &str) -> Option<f64> {
    out.lines()
        .find_map(|l| l.strip_prefix(key))
        .and_then(|r| r.split_ascii_whitespace().next())
        .and_then(|w| w.parse().ok())
}

fn run_one(cadical: &Path, file: &Path, opts: &[String], seed: u32, cap: f64) -> (i32, f64, u64) {
    let script = format!(
        "ulimit -t {}; exec \"$0\" -n \"$@\"",
        cap.ceil().max(1.0) as u64
    );
    let out = Command::new("sh")
        .args(["-c", &script])
        .arg(cadical)
        .args(opts)
        .arg(format!("--seed={seed}"))
        .arg(file)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(out) = out else { return (0, cap, 0) };
    let text = String::from_utf8_lossy(&out.stdout);
    let code = out
        .status
        .code()
        .filter(|c| matches!(c, 10 | 20))
        .unwrap_or(0);
    let conflicts = stat(&text, "c conflicts:").unwrap_or(0.0) as u64;
    let cpu = stat(&text, "c total process time since initialization:").unwrap_or(cap);
    if code == 0 {
        (0, cap.max(cpu.min(cap)), conflicts)
    } else {
        (code, cpu.min(cap), conflicts)
    }
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

pub(crate) fn main(args: &[String]) -> Result<bool, String> {
    let a = Args::new(
        args,
        &[
            "cap", "seeds", "jobs", "opt", "out", "cadical", "first", "only",
        ],
    )?;
    let cap: f64 = a.num("cap", 30.0)?;
    let seeds: u32 = a.num("seeds", 5)?;
    let first: u32 = a.num("first", 1)?;
    let jobs: usize = a.num("jobs", 8)?;
    let cadical = PathBuf::from(
        a.get("cadical")
            .map(str::to_owned)
            .or_else(|| std::env::var("SC_CADICAL").ok())
            .ok_or("SC_CADICAL is not set; use the shell `smt`")?,
    );
    let opts: Vec<String> = a
        .get("opt")
        .map(|s| s.split_ascii_whitespace().map(str::to_owned).collect())
        .unwrap_or_default();
    if a.plain.is_empty() {
        return Err("usage: bench sat [--cap S] [--seeds N] [--jobs N] DIR...".into());
    }
    let sets: Vec<PathBuf> = a.plain.iter().map(PathBuf::from).collect();
    let only: Option<Vec<String>> = match a.get("only") {
        Some(f) => Some(
            std::fs::read_to_string(f)
                .map_err(|e| format!("{f}: {e}"))?
                .lines()
                .map(str::to_owned)
                .collect(),
        ),
        None => None,
    };
    let mut names: Vec<String> = std::fs::read_dir(&sets[0])
        .map_err(|e| format!("{}: {e}", sets[0].display()))?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| {
            Path::new(n).extension().is_some_and(|x| x == "cnf")
                && sets.iter().all(|d| d.join(n).exists())
        })
        .filter(|n| {
            only.as_ref()
                .is_none_or(|o| o.iter().any(|x| format!("{x}.cnf") == *n))
        })
        .collect();
    names.sort();
    let mut queue = Vec::new();
    for seed in first..first + seeds {
        for n in &names {
            for s in 0..sets.len() {
                queue.push((s, n.clone(), seed));
            }
        }
    }
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::<Run>::new());
    std::thread::scope(|sc| {
        for _ in 0..jobs {
            sc.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((s, n, seed)) = queue.get(i) else {
                        break;
                    };
                    let (code, cpu, conflicts) =
                        run_one(&cadical, &sets[*s].join(n), &opts, *seed, cap);
                    done.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(Run {
                            set: *s,
                            file: n.clone(),
                            seed: *seed,
                            code,
                            cpu,
                            conflicts,
                        });
                }
            });
        }
    });
    let runs = done
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(out) = a.get("out") {
        std::fs::write(out, json_lines(&sets, &runs)).map_err(|e| format!("{out}: {e}"))?;
    }
    report(&sets, &names, &runs, seeds);
    Ok(true)
}

/// One JSON object for each run.
fn json_lines(sets: &[PathBuf], runs: &[Run]) -> String {
    let mut text = String::new();
    for r in runs {
        let _ = writeln!(
            text,
            "{{\"set\":\"{}\",\"file\":\"{}\",\"seed\":{},\"code\":{},\"cpu\":{:.3},\"conflicts\":{}}}",
            sets[r.set].display(),
            r.file,
            r.seed,
            r.code,
            r.cpu,
            r.conflicts
        );
    }
    text
}

fn report(sets: &[PathBuf], names: &[String], runs: &[Run], seeds: u32) {
    println!("{} files, {} seeds", names.len(), seeds);
    for (s, dir) in sets.iter().enumerate() {
        let mine: Vec<&Run> = runs.iter().filter(|r| r.set == s).collect();
        let mut per_seed: BTreeMap<u32, (f64, u64, usize)> = BTreeMap::new();
        for r in &mine {
            let e = per_seed.entry(r.seed).or_default();
            e.0 += r.cpu;
            e.1 += r.conflicts;
            e.2 += usize::from(r.code != 0);
        }
        let cpus: Vec<f64> = per_seed.values().map(|v| v.0).collect();
        let confl: Vec<f64> = per_seed.values().map(|v| v.1 as f64).collect();
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        let sd = |v: &[f64]| {
            let m = mean(v);
            (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (v.len().max(2) - 1) as f64).sqrt()
        };
        let solved: usize = per_seed.values().map(|v| v.2).sum();
        println!(
            "{}: cpu {:.1} s (sd over seeds {:.1}), conflicts {:.0} (sd {:.0}), solved {}/{}",
            dir.display(),
            mean(&cpus),
            sd(&cpus),
            mean(&confl),
            sd(&confl),
            solved,
            mine.len()
        );
    }
    // Per file: the median over seeds of each set.
    let mut ratios = Vec::new();
    println!("{:<70} median cpu per set (median conflicts)", "file");
    for n in names {
        let mut line = format!(
            "{:<70}",
            n.trim_end_matches(".cnf")
                .chars()
                .take(68)
                .collect::<String>()
        );
        let mut first = None;
        for s in 0..sets.len() {
            let mut cpu: Vec<f64> = runs
                .iter()
                .filter(|r| r.set == s && &r.file == n)
                .map(|r| r.cpu)
                .collect();
            let mut cf: Vec<f64> = runs
                .iter()
                .filter(|r| r.set == s && &r.file == n)
                .map(|r| r.conflicts as f64)
                .collect();
            if cpu.is_empty() {
                continue;
            }
            let (c, k) = (median(&mut cpu), median(&mut cf));
            let _ = write!(line, " {c:8.2} ({k:8.0})");
            match first {
                None => first = Some(c),
                Some(f) if s == 1 => ratios.push((c / f.max(0.01)).ln()),
                _ => {}
            }
        }
        println!("{line}");
    }
    if !ratios.is_empty() {
        let g = (ratios.iter().sum::<f64>() / ratios.len() as f64).exp();
        println!("geometric mean of median cpu, second set over first: {g:.3}");
    }
}
