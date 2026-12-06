//! `bench corpus profile`: one PULP variant through the steps of `synth` with a Tracy trace of
//! each step. The `siliconcraft` is built with the `tracy` feature into `target/tracy`, a
//! `tracy-capture` of the 0.14.1 tools (`nix/tracy-tools.nix`) records each step, and
//! `tracy-csvexport` turns the trace into the zone statistics that are printed. The slang and
//! ABC workers are separate processes: the CPU time and memory of the step include them, the
//! zones do not.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::manifest::parse_cells;
use super::proctree::Measured;
use super::synth::{self, Options, Profile};

/// How many zones are printed in each table.
const TOP: usize = 15;

/// The statistics of one zone name.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Zone {
    pub count: u64,
    pub total_ns: f64,
    pub self_ns: f64,
}

/// Reads the export of `tracy-csvexport` (separated by tabs: the tool does not quote a name, so a
/// name with a comma would break a comma separated file) into `(name, count, total_ns)` rows. The
/// columns are found by the header (`name`, `total_ns`, `counts`).
///
/// # Errors
/// An empty file, a missing column, a line with another number of fields than the header or a
/// number that does not parse.
pub(crate) fn parse_csv(text: &str) -> Result<Vec<(String, u64, f64)>> {
    let mut lines = text.lines();
    let header = lines.next().context("the export is empty")?;
    let cols: Vec<&str> = header.split('\t').collect();
    let at = |n: &str| {
        cols.iter()
            .position(|c| *c == n)
            .with_context(|| format!("the export has no column `{n}`"))
    };
    let (total, counts) = (at("total_ns")?, at("counts")?);
    let mut out = Vec::new();
    for line in lines.filter(|l| !l.is_empty()) {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() != cols.len() {
            bail!(
                "bad export line (expected {} fields, found {}): `{line}`",
                cols.len(),
                parts.len()
            );
        }
        let count = parts[counts]
            .trim()
            .parse::<u64>()
            .with_context(|| format!("bad count in `{line}`"))?;
        let tot = parts[total]
            .trim()
            .parse::<f64>()
            .with_context(|| format!("bad total_ns in `{line}`"))?;
        out.push((parts[0].to_owned(), count, tot));
    }
    Ok(out)
}

/// Joins the total-time and self-time exports by zone name. The zones of `siliconcraft` are named by the
/// step path (`opt`), `<step> \u{203a} <phase>` and the span name; the other fields are zone text.
pub(crate) fn join(
    total: &[(String, u64, f64)],
    own: &[(String, u64, f64)],
) -> BTreeMap<String, Zone> {
    let mut m: BTreeMap<String, Zone> = BTreeMap::new();
    for (n, c, t) in total {
        let z = m.entry(n.clone()).or_default();
        z.count += c;
        z.total_ns += t;
    }
    for (n, _, t) in own {
        m.entry(n.clone()).or_default().self_ns += t;
    }
    m
}

fn secs(ns: f64) -> f64 {
    ns / 1e9
}

/// The table of the `TOP` zones by `key`.
pub(crate) fn table(zones: &BTreeMap<String, Zone>, by_self: bool) -> String {
    let mut v: Vec<(&String, &Zone)> = zones.iter().collect();
    let key = |z: &Zone| if by_self { z.self_ns } else { z.total_ns };
    v.sort_by(|a, b| key(b.1).total_cmp(&key(a.1)).then(a.0.cmp(b.0)));
    let mut s = String::new();
    let _ = writeln!(
        s,
        "{:<28} {:>9} {:>10} {:>10} {:>10}",
        "zone", "count", "total s", "self s", "mean ms"
    );
    for (n, z) in v.into_iter().take(TOP) {
        let mean = if z.count == 0 {
            0.0
        } else {
            z.total_ns / f64::from(u32::try_from(z.count).unwrap_or(u32::MAX)) / 1e6
        };
        let _ = writeln!(
            s,
            "{n:<28} {:>9} {:>10.2} {:>10.2} {mean:>10.3}",
            z.count,
            secs(z.total_ns),
            secs(z.self_ns)
        );
    }
    s
}

fn export(tools: &Path, trace: &Path, own: bool) -> Result<String> {
    let mut c = Command::new(tools.join("bin/tracy-csvexport"));
    c.args(["-s", "\t"]);
    if own {
        c.arg("-e");
    }
    let out = c
        .arg(trace)
        .output()
        .context("cannot run tracy-csvexport")?;
    if !out.status.success() {
        bail!(
            "tracy-csvexport failed on {}: {}",
            trace.display(),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Builds `siliconcraft` with the `tracy` feature (`tracy-alloc` for the memory profile) into `target/tracy` and returns its path.
fn build_tracy_sc(root: &Path, alloc: bool) -> Result<PathBuf> {
    let target = root.join("target/tracy");
    let st = Command::new("cargo")
        .args([
            "build",
            "--release",
            "-p",
            "sc-cli",
            "--features",
            if alloc { "tracy-alloc" } else { "tracy" },
            "--locked",
        ])
        .env("CARGO_TARGET_DIR", &target)
        .current_dir(root)
        .status()
        .context("cannot run cargo")?;
    if !st.success() {
        bail!("the tracy build of sc failed ({st})");
    }
    Ok(target.join("release/siliconcraft"))
}

/// The steps the profiled flow runs: the full flow.
fn profiled_steps() -> Vec<&'static str> {
    synth::steps_of(synth::Buffering::Full)
}

/// Refuses a `--to` step that the profiled flow does not run.
fn check_to(to: &str) -> Result<()> {
    let steps = profiled_steps();
    if !steps.contains(&to) {
        bail!(
            "`--to {to}` is not a step of the profiled flow; the steps are {}",
            steps.join(", ")
        );
    }
    Ok(())
}

/// Runs the profile.
pub(crate) fn run(root: &Path, variant: &str, to: &str, cpu_limit: u64, alloc: bool) -> Result<()> {
    check_to(to)?;
    let tools = PathBuf::from(
        std::env::var_os("SC_TRACY_TOOLS")
            .context("SC_TRACY_TOOLS is not set; run inside `nix develop .#synth`")?,
    );
    let sc = build_tracy_sc(root, alloc)?;
    let logs = synth::run(
        root,
        &Options {
            corpus: super::set::Corpus::Pulp,
            variants: vec![variant.to_owned()],
            max_cells: parse_cells("5M")?,
            max_size: "5M".to_owned(),
            cpu_limit_s: Some(cpu_limit),
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            summary: None,
            to: Some(to.to_owned()),
            equiv: None,
            kit: super::kit::Kit::Sky130,
            buffering: synth::Buffering::Full,
            threads: super::elaborate::physical_cores(),
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
            profile: Some(Profile {
                tools: tools.clone(),
                sc,
            }),
        },
    )?;
    let work = logs.join(variant);
    println!("\nprofile of {variant}, files in {}", work.display());
    for step in profiled_steps() {
        let trace = work.join(format!("{step}.tracy"));
        let m: Option<Measured> =
            std::fs::read_to_string(work.join(format!("{step}.measure.json")))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
        let Some(m) = m else { continue };
        println!(
            "\n== {step}: {:.1} s wall, {:.1} s CPU (all processes), peak {} MiB (largest process {} MiB)",
            m.wall_s,
            m.cpu_s,
            m.sampled_peak_kib / 1024,
            m.max_rss_kib / 1024
        );
        if !trace.is_file() {
            println!("no trace (the capture did not connect)");
            continue;
        }
        let (tot, own) = (
            export(&tools, &trace, false)?,
            export(&tools, &trace, true)?,
        );
        std::fs::write(work.join(format!("{step}.total.csv")), &tot)?;
        std::fs::write(work.join(format!("{step}.self.csv")), &own)?;
        let zones = join(&parse_csv(&tot)?, &parse_csv(&own)?);
        println!("by total time\n{}", table(&zones, false));
        println!("by self time\n{}", table(&zones, true));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_to_step_the_flow_does_not_run_is_refused() {
        assert!(check_to("map").is_ok());
        assert!(check_to("verilog").is_ok());
        let e = check_to("map_delay").unwrap_err().to_string();
        assert!(e.contains("`--to map_delay` is not a step"), "{e}");
        assert!(
            !e.contains("map_delay,") && !e.contains(", map_delay"),
            "{e}"
        );
        assert!(check_to("nonsense").is_err());
    }

    const HEADER: &str = "name\tsrc_file\tsrc_line\ttotal_ns\ttotal_perc\tcounts\tmean_ns";

    #[test]
    fn names_with_commas_and_arrows_keep_their_columns() {
        let text = format!(
            "{HEADER}\nopt \u{203a} optimise\ta.rs\t1\t2000\t50.0\t3\t666\nfoo, bar\tb.rs\t2\t4000\t50.0\t7\t571\n"
        );
        let rows = parse_csv(&text).unwrap();
        assert_eq!(rows[0], ("opt \u{203a} optimise".to_owned(), 3, 2000.0));
        assert_eq!(rows[1], ("foo, bar".to_owned(), 7, 4000.0));
    }

    #[test]
    fn a_bad_number_or_field_count_is_an_error() {
        let bad = format!("{HEADER}\nx\ta.rs\t1\tNaNx\t50.0\t3\t6\n");
        let e = parse_csv(&bad).unwrap_err().to_string();
        assert!(e.contains("bad total_ns"), "{e}");
        let bad = format!("{HEADER}\nx\ta.rs\t1\t5\t50.0\tmany\t6\n");
        let e = parse_csv(&bad).unwrap_err().to_string();
        assert!(e.contains("bad count"), "{e}");
        let short = format!("{HEADER}\nx\ta.rs\t1\n");
        let e = parse_csv(&short).unwrap_err().to_string();
        assert!(e.contains("expected 7 fields, found 3"), "{e}");
        assert!(
            parse_csv("name\tcounts\n")
                .unwrap_err()
                .to_string()
                .contains("total_ns")
        );
    }

    #[test]
    fn total_and_self_join_by_name_and_sort() {
        let total = vec![("a".to_owned(), 2, 9e9), ("b".to_owned(), 1, 5e9)];
        let own = vec![("a".to_owned(), 2, 1e9), ("b".to_owned(), 1, 5e9)];
        let z = join(&total, &own);
        let by_total = table(&z, false);
        let by_self = table(&z, true);
        assert!(
            by_total.lines().nth(1).unwrap().starts_with("a "),
            "{by_total}"
        );
        assert!(
            by_self.lines().nth(1).unwrap().starts_with("b "),
            "{by_self}"
        );
        assert!(by_total.contains("9.00"), "{by_total}");
    }

    #[test]
    fn an_unknown_step_is_refused() {
        let e = run(Path::new("."), "x.y", "nope", 1, false).unwrap_err();
        assert!(e.to_string().contains("`--to nope` is not a step"), "{e}");
    }
}
