//! The records of a run, the summary and the comparison of two runs.

use std::collections::BTreeMap;
use std::fmt::Write;

use serde_json::{Value, json};

use crate::args::Args;

/// What the output of craft-bv says besides the answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Detail {
    /// What backs an `unsat`: `rewriting`, `unchecked`, `clauses` or `formula`.
    pub(crate) proof: Option<String>,
    /// Variables and clauses of the own clauses.
    pub(crate) own: Option<[u64; 2]>,
    /// Variables and clauses of the proved clauses.
    pub(crate) proved: Option<[u64; 2]>,
    /// Seconds of the walk that builds the proved store.
    pub(crate) build: Option<f64>,
    /// Seconds of the proof check of the proved clauses, the fill of the checker included.
    pub(crate) proved_check: Option<f64>,
}

impl Detail {
    fn to_json(&self) -> Value {
        json!({
            "proof": self.proof, "own": self.own, "proved": self.proved,
            "build": self.build, "proved_check": self.proved_check,
        })
    }

    fn from_json(v: Option<&Value>) -> Self {
        let Some(v) = v else {
            return Self::default();
        };
        let pair = |k: &str| {
            let a = v.get(k)?.as_array()?;
            Some([a.first()?.as_u64()?, a.get(1)?.as_u64()?])
        };
        Self {
            proof: v.get("proof").and_then(Value::as_str).map(str::to_owned),
            own: pair("own"),
            proved: pair("proved"),
            build: v.get("build").and_then(Value::as_f64),
            proved_check: v.get("proved_check").and_then(Value::as_f64),
        }
    }
}

/// The result of one file.
#[derive(Clone, Debug)]
pub(crate) struct Rec {
    pub(crate) name: String,
    pub(crate) family: String,
    pub(crate) solver: String,
    /// `sat`, `unsat`, `unknown`, `timeout` (CPU limit), `guard` (wall limit) or `error`.
    pub(crate) answer: String,
    /// CPU seconds of the solver; for craft-bv without the proof checker.
    pub(crate) cpu: f64,
    pub(crate) check_cpu: f64,
    /// For an unsatisfiable answer of craft-bv: whether a checker accepted its proof.
    pub(crate) checked: Option<bool>,
    pub(crate) timeout_s: f64,
    pub(crate) status: Option<bool>,
    pub(crate) wall: f64,
    /// A failure of the run: a wrong answer, an unchecked proof or an error.
    pub(crate) failure: Option<String>,
    /// The CPU seconds of each repeat.
    pub(crate) cpus: Vec<f64>,
    /// The calls of the SAT solver of craft-bv, when the run ended with its line of counts.
    pub(crate) runs: Option<u64>,
    /// The proof and the sizes that craft-bv reported.
    pub(crate) detail: Detail,
}

impl Rec {
    pub(crate) fn decided(&self) -> bool {
        self.answer == "sat" || self.answer == "unsat"
    }

    /// The CPU seconds when decided, else twice the limit.
    pub(crate) fn score(&self) -> f64 {
        if self.decided() {
            self.cpu
        } else {
            2.0 * self.timeout_s
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({
            "name": self.name, "family": self.family, "solver": self.solver,
            "answer": self.answer, "cpu": self.cpu, "check_cpu": self.check_cpu,
            "checked": self.checked, "timeout_s": self.timeout_s, "status": self.status,
            "wall": self.wall, "failure": self.failure, "cpus": self.cpus, "runs": self.runs,
            "detail": self.detail.to_json(),
        })
    }

    pub(crate) fn from_json(v: &Value) -> Option<Self> {
        let s = |k: &str| v.get(k)?.as_str().map(str::to_owned);
        let f = |k: &str| v.get(k)?.as_f64();
        Some(Self {
            name: s("name")?,
            family: s("family")?,
            solver: s("solver")?,
            answer: s("answer")?,
            cpu: f("cpu")?,
            check_cpu: f("check_cpu").unwrap_or(0.0),
            checked: v.get("checked").and_then(Value::as_bool),
            timeout_s: f("timeout_s")?,
            status: v.get("status").and_then(Value::as_bool),
            wall: f("wall").unwrap_or(0.0),
            failure: s("failure"),
            cpus: v
                .get("cpus")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_f64).collect())
                .unwrap_or_default(),
            runs: v.get("runs").and_then(Value::as_u64),
            detail: Detail::from_json(v.get("detail")),
        })
    }
}

/// The family of a file: the name up to the first `_`.
pub(crate) fn family_of(name: &str) -> String {
    name.split('_').next().unwrap_or(name).to_owned()
}

pub(crate) fn load_jsonl(path: &str) -> Result<Vec<Rec>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| {
            let v: Value = serde_json::from_str(l).map_err(|e| format!("{path}:{}: {e}", i + 1))?;
            Rec::from_json(&v).ok_or(format!("{path}:{}: not a record", i + 1))
        })
        .collect()
}

/// PAR-2: the mean of the scores.
pub(crate) fn par2(r: &[&Rec]) -> f64 {
    if r.is_empty() {
        0.0
    } else {
        r.iter().map(|x| x.score()).sum::<f64>() / r.len() as f64
    }
}

/// The text of the summary of one run.
pub(crate) fn summary(recs: &[Rec]) -> String {
    let all: Vec<&Rec> = recs.iter().collect();
    let solved = all.iter().filter(|r| r.decided()).count();
    let mut s = String::new();
    let t = recs.first().map_or(0.0, |r| r.timeout_s);
    let _ = writeln!(
        s,
        "PAR-2 {:.3} s  solved {solved}/{}  (CPU limit {t} s)",
        par2(&all),
        all.len()
    );
    let mut fam: BTreeMap<&str, Vec<&Rec>> = BTreeMap::new();
    for r in recs {
        fam.entry(r.family.as_str()).or_default().push(r);
    }
    let _ = writeln!(
        s,
        "{:<16} {:>5} {:>7} {:>9}",
        "family", "files", "solved", "PAR-2"
    );
    for (f, v) in &fam {
        let n = v.iter().filter(|r| r.decided()).count();
        let _ = writeln!(s, "{f:<16} {:>5} {n:>7} {:>9.3}", v.len(), par2(v));
    }
    let mut slow: Vec<&Rec> = all.iter().copied().filter(|r| r.decided()).collect();
    slow.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    let _ = writeln!(s, "slowest solved:");
    for r in slow.iter().take(8) {
        let _ = writeln!(s, "  {:>7.3} s  {}", r.cpu, r.name);
    }
    let unsolved: Vec<&str> = all
        .iter()
        .filter(|r| !r.decided() && r.answer != "guard")
        .map(|r| r.name.as_str())
        .collect();
    let _ = writeln!(s, "unsolved ({}): {}", unsolved.len(), unsolved.join(" "));
    let guard: Vec<&str> = all
        .iter()
        .filter(|r| r.answer == "guard")
        .map(|r| r.name.as_str())
        .collect();
    if !guard.is_empty() {
        let _ = writeln!(
            s,
            "ENDED BY THE WALL GUARD ({}, not timeouts): {}",
            guard.len(),
            guard.join(" ")
        );
    }
    let check: f64 = all.iter().map(|r| r.check_cpu).sum();
    if check > 0.0 {
        let _ = writeln!(s, "proof checker CPU (not scored): {check:.1} s");
    }
    for r in recs.iter().filter(|r| r.failure.is_some()) {
        let _ = writeln!(
            s,
            "FAILURE {}: {}",
            r.name,
            r.failure.as_deref().unwrap_or("")
        );
    }
    s
}

pub(crate) fn compare_main(args: &[String]) -> Result<bool, String> {
    let a = Args::new(args, &[])?;
    let [pa, pb] = &a.plain[..] else {
        return Err("usage: bench compare A.jsonl B.jsonl".into());
    };
    let (ra, rb) = (load_jsonl(pa)?, load_jsonl(pb)?);
    let text = compare(&ra, &rb);
    print!("{}", text.0);
    Ok(text.1)
}

/// The text of the comparison, and whether the runs agree.
pub(crate) fn compare(ra: &[Rec], rb: &[Rec]) -> (String, bool) {
    let mb: BTreeMap<&str, &Rec> = rb.iter().map(|r| (r.name.as_str(), r)).collect();
    let pairs: Vec<(&Rec, &Rec)> = ra
        .iter()
        .filter_map(|x| mb.get(x.name.as_str()).map(|y| (x, *y)))
        .collect();
    let mut s = String::new();
    let mut ok = true;
    let _ = writeln!(
        s,
        "A: {} files, B: {} files, common: {}",
        ra.len(),
        rb.len(),
        pairs.len()
    );
    let (xa, xb): (Vec<&Rec>, Vec<&Rec>) = pairs.iter().copied().unzip();
    let (pa, pb) = (par2(&xa), par2(&xb));
    let (sa, sb) = (
        xa.iter().filter(|r| r.decided()).count(),
        xb.iter().filter(|r| r.decided()).count(),
    );
    let _ = writeln!(
        s,
        "PAR-2 A {pa:.3}  B {pb:.3}  delta {:+.3} ({:+.1} %)  solved A {sa}  B {sb}",
        pb - pa,
        if pa > 0.0 {
            100.0 * (pb - pa) / pa
        } else {
            0.0
        }
    );
    s.push_str(&intervals(&pairs));
    let gained: Vec<&str> = pairs
        .iter()
        .filter(|(x, y)| !x.decided() && y.decided())
        .map(|(x, _)| x.name.as_str())
        .collect();
    let lost: Vec<&str> = pairs
        .iter()
        .filter(|(x, y)| x.decided() && !y.decided())
        .map(|(x, _)| x.name.as_str())
        .collect();
    let _ = writeln!(s, "gained ({}): {}", gained.len(), gained.join(" "));
    let _ = writeln!(s, "lost ({}): {}", lost.len(), lost.join(" "));
    for (x, y) in &pairs {
        if x.decided() && y.decided() && x.answer != y.answer {
            ok = false;
            let _ = writeln!(s, "DISAGREEMENT {}: A {}, B {}", x.name, x.answer, y.answer);
        }
    }
    for (tag, r) in [("A", ra), ("B", rb)] {
        let n = r.iter().filter(|r| r.failure.is_some()).count();
        if n > 0 {
            ok = false;
            let _ = writeln!(s, "FAILURES in {tag}: {n}");
        }
    }
    let mut big: Vec<(f64, &Rec, &Rec)> = pairs
        .iter()
        .map(|&(x, y)| (y.score() - x.score(), x, y))
        .collect();
    big.sort_by(|p, q| q.0.abs().total_cmp(&p.0.abs()));
    let _ = writeln!(s, "biggest changes (B - A, PAR-2 score):");
    for (d, x, y) in big.iter().take(10).filter(|b| b.0.abs() > 1e-9) {
        let _ = writeln!(
            s,
            "  {d:+8.3}  {:>7.3} -> {:>7.3}  {}",
            x.score(),
            y.score(),
            x.name
        );
    }
    // The families in which B is behind A: the sum of the PAR-2 score differences.
    let mut fam: BTreeMap<&str, (f64, usize, usize)> = BTreeMap::new();
    for (x, y) in &pairs {
        let e = fam.entry(x.family.as_str()).or_default();
        e.0 += y.score() - x.score();
        e.1 += 1;
        e.2 += usize::from(x.decided()) + usize::from(y.decided());
    }
    let mut worse: Vec<(&str, (f64, usize, usize))> = fam.into_iter().collect();
    worse.sort_by(|p, q| q.1.0.total_cmp(&p.1.0));
    let _ = writeln!(s, "families where B is behind A (sum of score B - A):");
    for (f, (d, n, _)) in worse.iter().take(10).filter(|w| w.1.0 > 1e-9) {
        let _ = writeln!(s, "  {d:+8.3}  {n:>3} files  {f}");
    }
    (s, ok)
}

/// The mean PAR-2 difference B - A with its interval, over all files and over the files that
/// reach the SAT solver.
fn intervals(pairs: &[(&Rec, &Rec)]) -> String {
    let mut s = String::new();
    let diff = |sel: &dyn Fn(&Rec, &Rec) -> bool| -> Vec<f64> {
        pairs
            .iter()
            .filter(|(x, y)| sel(x, y))
            .map(|(x, y)| y.score() - x.score())
            .collect()
    };
    // A file reaches the SAT solver when a run called it; a file that neither run decided is
    // counted as reaching it, its difference is 0 unless one run decided it.
    let reach = |x: &Rec, y: &Rec| {
        x.runs.is_some_and(|n| n > 0)
            || y.runs.is_some_and(|n| n > 0)
            || (!x.decided() && !y.decided())
    };
    for (tag, d) in [
        ("all files", diff(&|_, _| true)),
        ("files that reach the SAT solver", diff(&reach)),
    ] {
        let (m, lo, hi) = bootstrap(&d);
        let _ = writeln!(
            s,
            "mean PAR-2 difference B - A, {tag} ({}): {m:+.4}  95 % interval [{lo:+.4}, {hi:+.4}]",
            d.len()
        );
    }
    s
}

/// The mean of `d` and the 95 % interval of the mean by the percentile bootstrap: 10,000
/// resamples with a fixed seed.
pub(crate) fn bootstrap(d: &[f64]) -> (f64, f64, f64) {
    if d.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let n = d.len();
    let mean = d.iter().sum::<f64>() / n as f64;
    let mut rng = crate::families::Rng::new(1, "bootstrap");
    let mut means: Vec<f64> = (0..10_000)
        .map(|_| (0..n).map(|_| d[rng.below(n as u64) as usize]).sum::<f64>() / n as f64)
        .collect();
    means.sort_by(f64::total_cmp);
    (mean, means[249], means[9_749])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_interval_of_equal_differences_is_a_point_and_of_mixed_ones_has_the_mean_inside() {
        assert_eq!(bootstrap(&[2.0; 7]), (2.0, 2.0, 2.0));
        let (m, lo, hi) = bootstrap(&[-1.0, 0.0, 3.0, 1.0, -2.0, 0.5]);
        assert!(lo < m && m < hi && lo > -2.0 && hi < 3.0);
    }

    fn rec(name: &str, answer: &str, cpu: f64) -> Rec {
        Rec {
            name: name.into(),
            family: family_of(name),
            solver: "x".into(),
            answer: answer.into(),
            cpu,
            check_cpu: 0.0,
            checked: None,
            timeout_s: 5.0,
            status: None,
            wall: cpu,
            failure: None,
            cpus: vec![cpu],
            runs: None,
            detail: Detail::default(),
        }
    }

    #[test]
    fn par2_counts_an_unsolved_file_twice_the_limit() {
        let r = [rec("a_1", "sat", 1.0), rec("a_2", "timeout", 5.0)];
        let refs: Vec<&Rec> = r.iter().collect();
        assert!((par2(&refs) - 5.5).abs() < 1e-9);
        let again = Rec::from_json(&r[1].to_json()).expect("record");
        assert_eq!(again.answer, "timeout");
        assert!((again.score() - 10.0).abs() < 1e-9);
    }

    #[test]
    fn a_comparison_names_gains_losses_and_disagreements() {
        let a = [
            rec("f_1", "sat", 1.0),
            rec("f_2", "timeout", 5.0),
            rec("f_3", "unsat", 2.0),
            rec("f_4", "sat", 1.0),
        ];
        let b = [
            rec("f_1", "sat", 0.5),
            rec("f_2", "unsat", 1.0),
            rec("f_3", "timeout", 5.0),
            rec("f_4", "unsat", 1.0),
        ];
        let (text, ok) = compare(&a, &b);
        assert!(!ok);
        assert!(text.contains("gained (1): f_2"), "{text}");
        assert!(text.contains("lost (1): f_3"), "{text}");
        assert!(text.contains("DISAGREEMENT f_4: A sat, B unsat"), "{text}");
        assert!(text.contains("PAR-2 A 3.500  B 3.125"), "{text}");
        // Only the family `f` is in the runs; B is ahead there, so no family is listed as behind.
        assert!(!text.contains(" files  f"), "{text}");
        let (worse, _) = compare(&b, &a);
        assert!(worse.contains("+1.500    4 files  f"), "{worse}");
        let (_, same) = compare(&a, &a);
        assert!(same);
    }
}
