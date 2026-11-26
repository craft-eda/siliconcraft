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
use sc_equiv_search::induct::{
    LEAVES_HEADER, PROBE_HEADER, ProbeRow, export_pairs, pair_leaves, parse_dump, probe,
};

/// `cargo xtask sweep-probe` arguments.
#[derive(Args, Debug)]
pub struct Options {
    /// The folder of `equiv.sweep_log`.
    dir: PathBuf,
    /// The conflict limits to solve each open pair at, comma separated.
    #[arg(
        long,
        value_delimiter = ',',
        value_name = "N",
        required_unless_present_any = ["export", "leaves"]
    )]
    limits: Vec<u64>,
    /// Instead of solving, write each pair of `--pairs` as `<node>-<head>.aag` (a miter) and
    /// `<node>-<head>.txt` (the shape of its cones) in this folder.
    #[arg(long, value_name = "DIR", requires = "pairs")]
    export: Option<PathBuf>,
    /// The pairs to export: a tab separated file, header `node\thead`, one pair a line.
    #[arg(long, value_name = "FILE")]
    pairs: Option<PathBuf>,
    /// Instead of solving, write the leaf set of every open pair of every dump to this TSV
    /// (`file`, `node`, `head`, `leaves`, `inputs`, `latches` as runs of latch indices).
    #[arg(long, value_name = "FILE", conflicts_with = "export")]
    leaves: Option<PathBuf>,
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

/// Reads a pairs file: a header line `node\thead`, then `node\thead` lines.
fn read_pairs(text: &str) -> Result<Vec<(u32, u32)>> {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("node\thead") {
        bail!("the pairs file must start with the header `node<TAB>head`");
    }
    let mut out = Vec::new();
    for (i, l) in lines.enumerate() {
        if l.trim().is_empty() {
            continue;
        }
        let mut f = l.split('\t');
        let (Some(n), Some(h)) = (f.next(), f.next()) else {
            bail!("pairs line {}: need `node<TAB>head`", i + 2);
        };
        let n = n
            .trim()
            .parse()
            .with_context(|| format!("pairs line {}", i + 2))?;
        let h = h
            .trim()
            .parse()
            .with_context(|| format!("pairs line {}", i + 2))?;
        out.push((n, h));
    }
    Ok(out)
}

/// Writes the miters and reports of the listed pairs, each found in the first dump (in the
/// order of the names) that holds it.
fn export(o: &Options, out: &std::path::Path) -> Result<()> {
    let list = o.pairs.as_ref().context("--export needs --pairs")?;
    let wanted = read_pairs(
        &std::fs::read_to_string(list).with_context(|| format!("reading {}", list.display()))?,
    )?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(&o.dir)
        .with_context(|| format!("reading {}", o.dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "bin"))
        .collect();
    files.sort();
    std::fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    let mut left: Vec<(u32, u32)> = wanted;
    for f in &files {
        let bytes = std::fs::read(f).with_context(|| format!("reading {}", f.display()))?;
        let dump =
            parse_dump(&bytes).with_context(|| format!("{} is not a sweep dump", f.display()))?;
        let got = sc_kernel::run_at(o.threads, || export_pairs(&dump, &left))
            .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        let mut rest = Vec::new();
        for (w, g) in left.iter().zip(got) {
            let Some(g) = g else {
                rest.push(*w);
                continue;
            };
            let base = out.join(format!("{}-{}", g.node, g.head));
            std::fs::write(base.with_extension("aag"), g.aag)
                .with_context(|| format!("writing {}", base.display()))?;
            std::fs::write(base.with_extension("txt"), g.report)
                .with_context(|| format!("writing {}", base.display()))?;
        }
        left = rest;
    }
    if !left.is_empty() {
        bail!("pairs not in any dump of {}: {left:?}", o.dir.display());
    }
    Ok(())
}

/// Writes the leaf sets of all the open pairs of all the dumps.
fn leaves(o: &Options, out: &std::path::Path) -> Result<()> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(&o.dir)
        .with_context(|| format!("reading {}", o.dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "bin"))
        .collect();
    files.sort();
    if files.is_empty() {
        bail!("no sweep-*.bin in {}", o.dir.display());
    }
    let mut text = format!("file\t{LEAVES_HEADER}");
    for f in &files {
        let name = f
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let bytes = std::fs::read(f).with_context(|| format!("reading {name}"))?;
        let dump = parse_dump(&bytes).with_context(|| format!("{name} is not a sweep dump"))?;
        let got = sc_kernel::run_at(o.threads, || pair_leaves(&dump))
            .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        for r in got {
            text.push_str(&name);
            text.push('\t');
            text.push_str(&r.tsv_line());
        }
    }
    std::fs::write(out, text).with_context(|| format!("writing {}", out.display()))?;
    Ok(())
}

/// Runs the probe.
///
/// # Errors
///
/// A folder without dumps, a dump that does not read, or a file that cannot be written.
pub fn run(o: &Options) -> Result<()> {
    if let Some(out) = &o.export {
        return export(o, out);
    }
    if let Some(out) = &o.leaves {
        return leaves(o, out);
    }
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
            export: None,
            pairs: None,
            leaves: None,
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
            export: None,
            pairs: None,
            leaves: None,
            threads: 1,
        };
        let e = format!("{:#}", run(&o).unwrap_err());
        assert!(e.contains("not a sweep dump"), "{e}");
    }

    #[test]
    fn a_pairs_file_needs_its_header_and_numbers() {
        assert_eq!(
            read_pairs("node\thead\n3\t4\n\n5\t0\n").unwrap(),
            vec![(3, 4), (5, 0)]
        );
        assert!(read_pairs("3\t4\n").is_err());
        assert!(read_pairs("node\thead\nx\t4\n").is_err());
        assert!(read_pairs("node\thead\n7\n").is_err());
    }
}
