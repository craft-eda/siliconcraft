//! Measures the in-process SAT conflict budget on the generated query set of `sc-sat`.
//!
//! Part A runs every query with a high cap and records the conflicts it needs. Part B runs
//! the set again at each budget of a grid and records how many queries are answered and how
//! many conflicts the exhausted calls waste. Results are conflict counts, so they do not
//! depend on the machine. Raw rows go to CSV files in the output folder.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};
use sc_kernel::Job;
use sc_sat::benchset::budget_set;
use sc_sat::{BatSolver, Budget, SatResult, SatSolver};

/// The cap of part A.
const CAP: u64 = 1_000_000;
/// The rule that picks the default: the largest grid budget whose step from the previous one
/// still answers at least this many more queries per 1000 conflicts spent. It is a convention:
/// 0.28 would select 3000 instead of 1000.
const MIN_RETURN_PER_1000: f64 = 0.3;
/// The budgets of part B.
const GRID: [u64; 9] = [30, 100, 300, 1_000, 3_000, 10_000, 30_000, 100_000, 300_000];

fn kind(r: &SatResult) -> &'static str {
    match r {
        SatResult::Sat(_) => "sat",
        SatResult::Unsat(_) => "unsat",
        SatResult::Exhausted => "exhausted",
    }
}

/// The family of an instance: the leading words of its name, before the first number.
fn family(name: &str) -> &str {
    let end = name
        .split('-')
        .scan(0usize, |pos, seg| {
            let start = *pos;
            *pos += seg.len() + 1;
            Some((start, seg))
        })
        .find(|(_, seg)| seg.parse::<u64>().is_ok())
        .map_or(name.len(), |(start, _)| start.saturating_sub(1));
    &name[..end]
}

/// Runs the measurement and writes `queries.csv`, `grid.csv` and `summary.txt` to `out`.
pub fn run(out: &Path) -> Result<()> {
    std::fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    let set = budget_set();
    let job = Job::default();

    let mut queries = String::from("instance,query,result,conflicts\n");
    let mut needs: Vec<u64> = Vec::new();
    for inst in &set {
        let mut s = BatSolver::new();
        inst.load(&mut s);
        for (qi, q) in inst.queries.iter().enumerate() {
            let r = s
                .solve(q, Budget::conflicts(CAP), &job)
                .map_err(|d| anyhow::anyhow!("{}", d.message))?;
            let used = s.stats().last_conflicts;
            writeln!(queries, "{},{qi},{},{used}", inst.name, kind(&r))?;
            if !matches!(r, SatResult::Exhausted) {
                needs.push(used);
            }
        }
    }
    std::fs::write(out.join("queries.csv"), &queries)?;
    let total = set.iter().map(|i| i.queries.len()).sum::<usize>();

    let mut grid = String::from("budget,answered,exhausted,conflicts_total,conflicts_wasted\n");
    let mut summary = format!(
        "queries {total}, answered within the cap of {CAP}: {}\n\n",
        needs.len()
    );
    let mut families = String::from("budget,family,answered,exhausted\n");
    summary.push_str("budget  answered  exhausted  conflicts_total  conflicts_wasted\n");
    let mut rows: Vec<(u64, u64, u64)> = Vec::new();
    for b in GRID {
        let (mut answered, mut exhausted, mut spent, mut wasted) = (0u64, 0u64, 0u64, 0u64);
        let mut per_family: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
        for inst in &set {
            let mut s = BatSolver::new();
            inst.load(&mut s);
            for q in &inst.queries {
                let r = s
                    .solve(q, Budget::conflicts(b), &job)
                    .map_err(|d| anyhow::anyhow!("{}", d.message))?;
                let used = s.stats().last_conflicts;
                spent += used;
                let f = per_family.entry(family(&inst.name)).or_default();
                if matches!(r, SatResult::Exhausted) {
                    exhausted += 1;
                    wasted += used;
                    f.1 += 1;
                } else {
                    answered += 1;
                    f.0 += 1;
                }
            }
        }
        for (f, (a, e)) in &per_family {
            writeln!(families, "{b},{f},{a},{e}")?;
        }
        rows.push((b, answered, spent));
        writeln!(grid, "{b},{answered},{exhausted},{spent},{wasted}")?;
        writeln!(
            summary,
            "{b:>6}  {answered:>8}  {exhausted:>9}  {spent:>15}  {wasted:>16}"
        )?;
    }
    summary.push_str("\nmarginal return, extra answers per 1000 extra conflicts:\n");
    let mut chosen = GRID[0];
    for w in rows.windows(2) {
        let ((_, a0, c0), (b1, a1, c1)) = (w[0], w[1]);
        #[allow(clippy::cast_precision_loss, reason = "counts are far below 2^52")]
        let ret = (a1 - a0) as f64 * 1000.0 / (c1.saturating_sub(c0).max(1)) as f64;
        writeln!(summary, "{b1:>6}  {ret:.2}")?;
        if ret >= MIN_RETURN_PER_1000 {
            chosen = b1;
        }
    }
    writeln!(
        summary,
        "rule (largest budget with marginal return >= {MIN_RETURN_PER_1000}) selects {chosen}"
    )?;
    needs.sort_unstable();
    let pct = |p: usize| {
        needs
            .get((needs.len() * p / 100).min(needs.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0)
    };
    writeln!(
        summary,
        "\nconflicts needed by answered queries: median {}, p75 {}, p90 {}, p95 {}, max {}",
        pct(50),
        pct(75),
        pct(90),
        pct(95),
        needs.last().copied().unwrap_or(0)
    )?;
    std::fs::write(out.join("grid.csv"), &grid)?;
    std::fs::write(out.join("families.csv"), &families)?;
    std::fs::write(out.join("summary.txt"), &summary)?;
    print!("{summary}");
    Ok(())
}
