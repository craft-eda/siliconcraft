//! The ISPD 2005 contest scripts `hpwl.pl` and `legal2.pl`, run as `perl` processes.
//!
//! The scripts state no licence, so they come from nix (`SC_ISPD2005_SCRIPTS`, built by
//! `nix/ispd2005-scripts.nix`) and are never copied into the repository. Only this module
//! runs them. It parses their standard output and rejects output that is cut short or
//! reports an abnormal end.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// The error types `legal2.pl` counts, in its order: a fixed object moved, a movable object
/// outside the placement area, an object not aligned to a row, an overlap.
pub const LEGAL_TYPES: usize = 4;

/// The result of `legal2.pl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegalReport {
    /// The number of errors of each type 0 to 3.
    pub errors_by_type: [u64; LEGAL_TYPES],
}

impl LegalReport {
    /// True when no error of any type was counted.
    pub fn is_legal(&self) -> bool {
        self.errors_by_type.iter().all(|&n| n == 0)
    }
}

/// The directory of the scripts: `SC_ISPD2005_SCRIPTS` (set by `nix develop .#bench`).
fn scripts_dir() -> Result<PathBuf> {
    let d = std::env::var_os("SC_ISPD2005_SCRIPTS")
        .context("SC_ISPD2005_SCRIPTS is not set; run inside `nix develop .#bench`")?;
    Ok(PathBuf::from(d))
}

/// The file `<bench>/<name>.<ext>`, where `name` is the folder name of `bench`.
fn bench_file(bench: &Path, ext: &str) -> Result<PathBuf> {
    let name = bench
        .file_name()
        .and_then(|n| n.to_str())
        .with_context(|| format!("{} has no benchmark name", bench.display()))?;
    let p = bench.join(format!("{name}.{ext}"));
    if !p.is_file() {
        bail!("{} is missing", p.display());
    }
    std::path::absolute(&p).with_context(|| format!("cannot resolve {}", p.display()))
}

/// Runs `perl script args` in `cwd` and returns its standard output. A failed start or a
/// non-zero exit is an error that carries the output.
fn run_perl(script: &str, args: &[&Path], cwd: &Path) -> Result<String> {
    let path = scripts_dir()?.join(script);
    let out = Command::new("perl")
        .arg(&path)
        .args(args)
        .current_dir(cwd)
        .output()
        .with_context(|| format!("cannot run `perl {}`", path.display()))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        bail!(
            "{script} failed ({}): {}{}",
            out.status,
            String::from_utf8_lossy(&out.stderr),
            tail(&text)
        );
    }
    Ok(text)
}

/// The last lines of `text`, for an error message.
fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(5)..].join("\n")
}

/// Fails when the script reports an error or an abnormal end in its output.
fn reject_script_errors(script: &str, text: &str) -> Result<()> {
    if let Some(l) = text
        .lines()
        .find(|l| l.contains("Abnormal condition") || l.trim_start().starts_with("ERROR:"))
    {
        bail!("{script} reported: {}", l.trim());
    }
    Ok(())
}

/// The object count printed on the line after the line that starts with `phase`:
/// `Total <n> objects`.
fn objects_after(text: &str, phase: &str) -> Result<u64> {
    let mut lines = text.lines();
    lines
        .find(|l| l.starts_with(phase))
        .with_context(|| format!("hpwl.pl printed no `{phase}` line: {}", tail(text)))?;
    let line = lines.next().unwrap_or_default();
    let mut w = line.split_whitespace();
    match (w.next(), w.next(), w.next()) {
        (Some("Total"), Some(n), Some(o)) if o.starts_with("objects") => n
            .parse()
            .with_context(|| format!("hpwl.pl: bad object count in `{line}`")),
        _ => bail!("hpwl.pl: expected `Total <n> objects` after `{phase}`, found `{line}`"),
    }
}

/// The total wirelength from the output of `hpwl.pl`: the number after `Total HPWL:`. The
/// object counts of the node file (phase 1) and of the solution (phase 3) must be equal, so a
/// solution that lacks objects is rejected.
pub fn parse_hpwl_stdout(text: &str) -> Result<f64> {
    reject_script_errors("hpwl.pl", text)?;
    let nodes = objects_after(text, "Phase 1:")?;
    let solution = objects_after(text, "Phase 3: Solution")?;
    if nodes != solution {
        bail!("hpwl.pl: the node file has {nodes} objects but the solution has {solution}");
    }
    let value = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("Total HPWL:"))
        .with_context(|| format!("hpwl.pl printed no `Total HPWL:` line: {}", tail(text)))?;
    let v: f64 = value
        .trim()
        .parse()
        .with_context(|| format!("hpwl.pl: bad HPWL `{}`", value.trim()))?;
    if !(v.is_finite() && v >= 0.0) {
        bail!("hpwl.pl: HPWL {v} is not a non-negative number");
    }
    Ok(v)
}

/// The error counts from the output of `legal2.pl`: the four `type<TAB>count` lines after
/// `ERROR SUMMARY`.
pub fn parse_legal_stdout(text: &str) -> Result<LegalReport> {
    reject_script_errors("legal2.pl", text)?;
    let mut lines = text.lines();
    lines
        .find(|l| l.starts_with("ERROR SUMMARY"))
        .with_context(|| format!("legal2.pl printed no ERROR SUMMARY: {}", tail(text)))?;
    let header = lines.next().unwrap_or_default();
    if header.split_whitespace().collect::<Vec<_>>() != ["Type", "Occurrences"] {
        bail!("legal2.pl: unexpected summary header `{header}`");
    }
    let mut errors_by_type = [0_u64; LEGAL_TYPES];
    for (i, slot) in errors_by_type.iter_mut().enumerate() {
        let line = lines
            .next()
            .with_context(|| format!("legal2.pl output ends before the line of type {i}"))?;
        let mut f = line.split_whitespace();
        let (ty, n) = (f.next(), f.next());
        if ty != Some(&i.to_string()) || f.next().is_some() {
            bail!("legal2.pl: expected the line of type {i}, found `{line}`");
        }
        *slot = n
            .and_then(|n| n.parse().ok())
            .with_context(|| format!("legal2.pl: bad count in `{line}`"))?;
    }
    Ok(LegalReport { errors_by_type })
}

/// The half-perimeter wirelength of the solution `sol_pl` of the benchmark in folder `bench`
/// (for example `$SC_ISPD2005/adaptec1`), as printed by `hpwl.pl`, in the unit of the
/// benchmark files. `hpwl.pl` takes the fixed objects from the benchmark's own `.pl`.
pub fn hpwl(bench: &Path, sol_pl: &Path) -> Result<f64> {
    let sol = std::path::absolute(sol_pl)
        .with_context(|| format!("cannot resolve {}", sol_pl.display()))?;
    let nodes = bench_file(bench, "nodes")?;
    let pl = bench_file(bench, "pl")?;
    let nets = bench_file(bench, "nets")?;
    let cwd = tempfile::tempdir().context("cannot make a temporary directory")?;
    let text = run_perl("hpwl.pl", &[&nodes, &pl, &sol, &nets], cwd.path())?;
    parse_hpwl_stdout(&text)
}

/// The legality errors of the solution `sol_pl` of the benchmark in folder `bench`, as counted
/// by `legal2.pl`. The script writes `legality.error` into its working folder, a temporary one.
pub fn legal(bench: &Path, sol_pl: &Path) -> Result<LegalReport> {
    let sol = std::path::absolute(sol_pl)
        .with_context(|| format!("cannot resolve {}", sol_pl.display()))?;
    let nodes = bench_file(bench, "nodes")?;
    let pl = bench_file(bench, "pl")?;
    let scl = bench_file(bench, "scl")?;
    let cwd = tempfile::tempdir().context("cannot make a temporary directory")?;
    let text = run_perl("legal2.pl", &[&nodes, &pl, &sol, &scl], cwd.path())?;
    parse_legal_stdout(&text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    /// Output of `hpwl.pl` as the script prints it (its print statements), constructed for a
    /// five-object design; not captured from a run.
    const HPWL_OUT: &str = "NumNodes: 5 NumTerminals: 1\n\
Phase 1: Node file processing is done.\n         Total 5 objects (terminal 1).\n\
Phase 2: Input PL file processing is done.\n         Total 5 objects\n\
Phase 3: Solution PL file processing is done.\n         Total 5 objects\n\
NumNets: 2 NumPins: 6\n\
Phase 3: Net file processing is done.\n         Total 2 nets 6 pins.\n\
         Total HPWL: 73301234.5\n";

    /// Output of `legal2.pl` as the script prints it, constructed with the given counts.
    fn legal_out(counts: [u64; 4]) -> String {
        let mut s = String::from(
            "Phase 5: Map Drawing is done.\n         Total 9 objects.\n\nERROR SUMMARY.....\nType\tOccurrences\n",
        );
        for (i, n) in counts.iter().enumerate() {
            let _ = writeln!(s, "{i}\t{n}");
        }
        s
    }

    fn hpwl_err(text: &str) -> String {
        parse_hpwl_stdout(text).unwrap_err().to_string()
    }

    fn legal_err(text: &str) -> String {
        parse_legal_stdout(text).unwrap_err().to_string()
    }

    #[test]
    fn parse_hpwl_stdout_reads_the_total() {
        assert!((parse_hpwl_stdout(HPWL_OUT).unwrap() - 73_301_234.5).abs() < 1e-9);
        let sci = HPWL_OUT.replace("73301234.5", "7.33012345e+07");
        assert!((parse_hpwl_stdout(&sci).unwrap() - 73_301_234.5).abs() < 1e-6);
    }

    #[test]
    fn parse_hpwl_rejects_differing_object_counts() {
        let fewer = HPWL_OUT.replace(
            "Phase 3: Solution PL file processing is done.\n         Total 5 objects",
            "Phase 3: Solution PL file processing is done.\n         Total 4 objects",
        );
        let e = hpwl_err(&fewer);
        assert!(
            e.contains("node file has 5 objects but the solution has 4"),
            "{e}"
        );
    }

    #[test]
    fn parse_hpwl_rejects_bad_values() {
        let with = |v: &str| HPWL_OUT.replace("73301234.5", v);
        assert!(hpwl_err(&with("abc")).contains("bad HPWL `abc`"));
        assert!(hpwl_err(&with("-3")).contains("HPWL -3 is not a non-negative number"));
        assert!(hpwl_err(&with("Inf")).contains("HPWL inf is not a non-negative number"));
        assert!(hpwl_err(&with("NaN")).contains("HPWL NaN is not a non-negative number"));
    }

    #[test]
    fn parse_legal_stdout_counts_types() {
        for t in 0..4 {
            let mut counts = [0_u64; 4];
            counts[t] = 7 + t as u64;
            let r = parse_legal_stdout(&legal_out(counts)).unwrap();
            assert_eq!(r.errors_by_type, counts, "type {t}");
            assert!(!r.is_legal());
        }
        assert!(parse_legal_stdout(&legal_out([0; 4])).unwrap().is_legal());
    }

    #[test]
    fn parse_rejects_truncated_output() {
        assert!(hpwl_err("NumNodes: 5 NumTerminals: 1\n").contains("no `Phase 1:` line"));
        let no_total = HPWL_OUT.rsplit_once("Total HPWL").unwrap().0;
        assert!(hpwl_err(no_total).contains("no `Total HPWL:` line"));
        let full = legal_out([0, 0, 1, 2]);
        for t in 0..4 {
            let cut = full.split_once(&format!("{t}\t")).unwrap().0;
            let e = legal_err(cut);
            assert!(
                e.contains(&format!("ends before the line of type {t}")),
                "{t}: {e}"
            );
        }
        assert!(legal_err("Phase 5: Map Drawing is done.\n").contains("no ERROR SUMMARY"));
        assert!(legal_err(&full.replace("2\t1", "9\t1")).contains("expected the line of type 2"));
    }

    #[test]
    fn parse_legal_rejects_extra_fields_and_bad_counts() {
        let e = legal_err(&legal_out([0, 0, 1, 2]).replace("2\t1\n", "2\t1\t5\n"));
        assert!(
            e.contains("expected the line of type 2, found `2\t1\t5`"),
            "{e}"
        );
        let e = legal_err(&legal_out([0, 0, 1, 2]).replace("2\t1\n", "2\tx\n"));
        assert!(e.contains("bad count in `2\tx`"), "{e}");
        let e = legal_err(&legal_out([0; 4]).replace("Occurrences", "Count"));
        assert!(e.contains("unexpected summary header"), "{e}");
    }

    #[test]
    fn parse_rejects_script_errors() {
        // The script prints its error lines with a leading tab.
        let text = format!("\tERROR: Object x is NOT defined in ObjectDB.\n{HPWL_OUT}");
        let e = hpwl_err(&text);
        assert!(
            e.contains("hpwl.pl reported: ERROR: Object x is NOT defined"),
            "{e}"
        );
        let abnormal = format!("Abnormal condition happened. Exit\n{}", legal_out([0; 4]));
        assert!(legal_err(&abnormal).contains("legal2.pl reported: Abnormal condition"));
    }
}
