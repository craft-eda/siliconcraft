//! `cargo xtask sweep-probe <dir> --limits a,b,c`: solves the pairs that the sweeps of an
//! induction left open again, at other conflict limits.
//!
//! The folder is the one of `equiv.sweep_log` (`sweep-<loop>-<round>[-reset].bin`). For each
//! dump, in the order of the names, each pair whose real call ran out of conflicts is solved on
//! the final swept graph in a solver of its own at each limit (`sc_equiv_search::induct::probe`),
//! so the answer is exact for the merges the real sweep made but does not carry the learned
//! clauses of the calls before it. The rows go to `probe.tsv` in the folder, in the order of the
//! dumps, pairs and limits (the same at any thread count), and a summary per limit is printed.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::Args;
use sc_equiv_search::induct::{PROBE_HEADER, ProbeRow, parse_dump, probe};

/// `cargo xtask sweep-probe` arguments.
#[derive(Args, Debug)]
pub struct Options {
    /// The folder of `equiv.sweep_log`.
    dir: PathBuf,
    /// The conflict limits to solve each open pair at, comma separated.
    #[arg(long, value_delimiter = ',', required = true, value_name = "N")]
    limits: Vec<u64>,
    /// The threads; 0 is the available parallelism.
    #[arg(long, default_value_t = 0)]
    threads: usize,
}

/// What a limit gave over all the pairs.
#[derive(Default)]
struct Sum {
    pairs: u64,
    unsat: u64,
    sat: u64,
    exhausted: u64,
    stopped: u64,
    conflicts: u64,
}

/// The summary of the rows by limit, one line each, in the order of the limits.
fn summary(rows: &[(String, ProbeRow)], limits: &[u64]) -> String {
    let mut by: BTreeMap<u64, Sum> = limits.iter().map(|&l| (l, Sum::default())).collect();
    for (_, r) in rows {
        let s = by.entry(r.limit).or_default();
        s.pairs += 1;
        s.conflicts += r.conflicts;
        match r.outcome {
            "unsat" => s.unsat += 1,
            "sat" => s.sat += 1,
            "exhausted" => s.exhausted += 1,
            _ => s.stopped += 1,
        }
    }
    let mut out = String::new();
    for l in limits {
        let Some(s) = by.get(l) else { continue };
        let _ = writeln!(
            out,
            "limit {l}: {} pairs, {} unsat, {} sat, {} exhausted, {} stopped, {} conflicts",
            s.pairs, s.unsat, s.sat, s.exhausted, s.stopped, s.conflicts
        );
    }
    out
}

/// Runs the probe.
///
/// # Errors
///
/// A folder without dumps, a dump that does not read, or a file that cannot be written.
pub fn run(o: &Options) -> Result<()> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(&o.dir)
        .with_context(|| format!("reading {}", o.dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "bin"))
        .collect();
    files.sort();
    if files.is_empty() {
        bail!("no sweep-*.bin in {}", o.dir.display());
    }
    let mut rows: Vec<(String, ProbeRow)> = Vec::new();
    for f in &files {
        let name = f
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let bytes = std::fs::read(f).with_context(|| format!("reading {name}"))?;
        let dump = parse_dump(&bytes).with_context(|| format!("{name} is not a sweep dump"))?;
        let got = sc_kernel::run_at(o.threads, || probe(&dump, &o.limits))
            .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        println!(
            "{name}: {} nodes, {} open pairs, limit {}",
            dump.node_count(),
            dump.pairs.len(),
            dump.limit
        );
        rows.extend(got.into_iter().map(|r| (name.clone(), r)));
    }
    let mut text = format!("file\t{PROBE_HEADER}");
    for (name, r) in &rows {
        text.push_str(name);
        text.push('\t');
        text.push_str(&r.tsv_line());
    }
    let out = o.dir.join("probe.tsv");
    std::fs::write(&out, text).with_context(|| format!("writing {}", out.display()))?;
    print!("{}", summary(&rows, &o.limits));
    println!("rows: {}", out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(limit: u64, outcome: &'static str, conflicts: u64) -> ProbeRow {
        ProbeRow {
            pair: 0,
            node: 1,
            head: 2,
            kind: "class",
            real_conflicts: 100,
            real_limit: 100,
            limit,
            outcome,
            conflicts,
        }
    }

    #[test]
    fn the_summary_counts_each_outcome_per_limit() {
        let rows = vec![
            ("a.bin".to_owned(), row(10, "exhausted", 10)),
            ("a.bin".to_owned(), row(100, "unsat", 40)),
            ("b.bin".to_owned(), row(10, "sat", 3)),
            ("b.bin".to_owned(), row(100, "exhausted", 100)),
        ];
        assert_eq!(
            summary(&rows, &[10, 100]),
            "limit 10: 2 pairs, 0 unsat, 1 sat, 1 exhausted, 0 stopped, 13 conflicts\n\
             limit 100: 2 pairs, 1 unsat, 0 sat, 1 exhausted, 0 stopped, 140 conflicts\n"
        );
    }

    #[test]
    fn a_folder_without_dumps_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let o = Options {
            dir: d.path().to_owned(),
            limits: vec![1],
            threads: 1,
        };
        assert!(run(&o).unwrap_err().to_string().contains("no sweep-*.bin"));
    }

    #[test]
    fn a_corrupt_dump_is_an_error_not_a_panic() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("sweep-1-1.bin"), b"SCSWEEP\0 cut").unwrap();
        let o = Options {
            dir: d.path().to_owned(),
            limits: vec![1],
            threads: 1,
        };
        let e = format!("{:#}", run(&o).unwrap_err());
        assert!(e.contains("not a sweep dump"), "{e}");
    }
}
