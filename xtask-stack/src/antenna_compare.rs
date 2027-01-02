//! `cargo xtask bench antenna-compare`: the antenna check of `sc-drc` (`route.antenna_check`)
//! against `OpenROAD`'s `check_antennas -verbose` on the same routed DEF.
//!
//! Both read the same technology and cell LEF files and the same DEF. Ours runs in this process
//! as the registered command, at one thread and at `--threads` (the two `ratios_out` and
//! `violations_out` files must be byte-identical). The reference runs as a process under the
//! memory cap and time limit of the ORFS runner and writes its report with `-report_file`; `--report`
//! reads a report that was written earlier (the pinned case of the unit tests), so no tool is
//! needed.
//!
//! The entries are matched by net, layer, gate (`instance/pin`) and ratio kind (partial area,
//! cumulative area, partial side area, cumulative side area; the cut layers have the first two).
//! The reference checker reports the default oxide model only, so ours are the rows of the
//! lowest oxide model. A violation is a ratio over a limit that is not 0, in both. It prints per
//! layer and kind the matched, ours-only and theirs-only entries and violations, the worst
//! difference of the ratios, the time of ours at both thread counts, the parallel efficiency (CPU
//! over wall times threads), the share of samples with at most one thread running and the peak
//! resident set of the process.
//!
//! The report prints a ratio with two decimals (`{:7.2f}`), so a ratio of ours agrees when it
//! differs by at most half of the last printed digit (`PRINT_HALF`) plus 1e-6 of its value. The
//! agreement of the ratios to 1e-6 relative cannot be shown from the report: the violation sets
//! and the printed digits are what the comparison decides. Not part of CI; the unit tests,
//! which read the pinned report, are.

#![allow(
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "a measurement: wall-clock time, counts as floats"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use craft_cmd_base::BuildId;
use craft_db::LibSet;
use craft_kernel::Ctx;
use sc_app::Registry;

use crate::drc_compare::{
    Kit, Sampler, env_dir, kit_files_of, libset, load, load_average, peak_mib, timed,
};

/// Half of the last digit that the report prints.
pub(crate) const PRINT_HALF: f64 = 0.005;

/// The options of one run.
#[derive(Debug, Clone)]
pub struct Options {
    pub def: PathBuf,
    pub kit: Kit,
    pub tech_lef: Option<PathBuf>,
    pub cell_lefs: Vec<PathBuf>,
    pub threads: u32,
    pub out: Option<PathBuf>,
    /// A report of the reference that was written earlier, read instead of running it.
    pub report: Option<PathBuf>,
    pub ours_only: bool,
    pub timeout_s: Option<u64>,
    pub mem_cap_gib: Option<u64>,
}

/// The ratio kinds of the report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Class {
    Par,
    Psr,
    Car,
    Csr,
}

impl Class {
    const ALL: [Class; 4] = [Class::Par, Class::Psr, Class::Car, Class::Csr];

    fn name(self) -> &'static str {
        match self {
            Class::Par => "partial_area",
            Class::Psr => "partial_side",
            Class::Car => "cumulative_area",
            Class::Csr => "cumulative_side",
        }
    }

    /// The kind of a rule name of the report (`Required ratio: .. (<rule>)`).
    fn of_rule(rule: &str) -> Option<Class> {
        match rule {
            "Gate area" => Some(Class::Par),
            "Side area" => Some(Class::Psr),
            "Cumulative area" => Some(Class::Car),
            "Cumulative side area" => Some(Class::Csr),
            _ => None,
        }
    }
}

/// One ratio of one gate on one layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Entry {
    pub actual: f64,
    pub limit: f64,
    pub violated: bool,
}

/// The entries by net, layer, gate and kind.
pub(crate) type Entries = BTreeMap<(String, String, String, Class), Entry>;

/// `name` without the backslashes of the escape of the reference (`a\[1\]` is `a[1]`).
fn unescape(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The entries of a report of `check_antennas -verbose`. The reference writes a net or instance
/// name with a backslash before a bracket (the escape of the DEF); ours are the names themselves.
///
/// # Errors
/// A line that is not part of the format, or a number that does not parse.
pub(crate) fn parse_report(text: &str) -> Result<Entries> {
    let mut out = Entries::new();
    let (mut net, mut gate, mut layer) = (String::new(), String::new(), String::new());
    let mut pending: Option<f64> = None;
    for (i, line) in text.lines().enumerate() {
        let at = || format!("report line {}: `{line}`", i + 1);
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(n) = line.strip_prefix("Net: ") {
            net = unescape(n.trim());
        } else if let Some(p) = line.strip_prefix("  Pin:") {
            let name = p.split_whitespace().next().with_context(at)?;
            gate = unescape(name);
        } else if let Some(l) = line.strip_prefix("    Layer: ") {
            l.trim().clone_into(&mut layer);
        } else if let Some(rest) = t.strip_prefix("Required ratio:") {
            let actual = pending
                .take()
                .with_context(|| format!("{}: no ratio", at()))?;
            let rest = rest.trim();
            let (num, rule) = rest.split_once('(').with_context(at)?;
            let limit: f64 = num.trim().parse().with_context(at)?;
            let (rule, tail) = rule.split_once(')').with_context(at)?;
            let class = Class::of_rule(rule).with_context(|| format!("{}: unknown rule", at()))?;
            let violated = tail.contains("(VIOLATED)");
            let key = (net.clone(), layer.clone(), gate.clone(), class);
            if out
                .insert(
                    key,
                    Entry {
                        actual,
                        limit,
                        violated,
                    },
                )
                .is_some()
            {
                bail!("{}: the same entry twice", at());
            }
        } else if t.contains("ratio:") {
            let v = t.rsplit(':').next().with_context(at)?;
            pending = Some(v.trim().parse().with_context(at)?);
        } else {
            bail!("{}: not in the format of the report", at());
        }
    }
    if out.is_empty() {
        bail!("the report has no entry");
    }
    Ok(out)
}

/// The entries of our `ratios_out` file, for the lowest oxide model. A net name of the file is
/// written as in a DEF (a backslash before a bracket), an instance name is not: both are
/// compared without the backslashes.
///
/// # Errors
/// A line with the wrong number of columns or a number that does not parse.
pub(crate) fn parse_ratios(text: &str) -> Result<(Entries, usize)> {
    let mut out = Entries::new();
    let mut oxide: Option<u8> = None;
    let mut other_models = 0;
    let mut rows = Vec::new();
    for line in text.lines().skip(1) {
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() != 14 {
            bail!("a ratios line with {} columns: `{line}`", c.len());
        }
        let m: u8 = c[2].parse().with_context(|| format!("oxide in `{line}`"))?;
        oxide = Some(oxide.map_or(m, |o| o.min(m)));
        rows.push((m, c));
    }
    for (m, c) in rows {
        if Some(m) != oxide {
            other_models += 1;
            continue;
        }
        let num = |s: &str| -> Result<f64> { s.parse().with_context(|| format!("number `{s}`")) };
        for (class, a, l) in [
            (Class::Par, 6, 7),
            (Class::Psr, 8, 9),
            (Class::Car, 10, 11),
            (Class::Csr, 12, 13),
        ] {
            if c[a] == "-" {
                continue;
            }
            // A `-` is no limit, which is 0 in the report of the other tool.
            let limit = if c[l] == "-" { 0.0 } else { num(c[l])? };
            let actual = num(c[a])?;
            out.insert(
                (unescape(c[0]), c[1].to_owned(), unescape(c[3]), class),
                Entry {
                    actual,
                    limit,
                    violated: limit != 0.0 && actual > limit,
                },
            );
        }
    }
    Ok((out, other_models))
}

/// The figures of one run of ours.
pub(crate) struct Ours {
    pub ratios: String,
    pub violations: String,
    pub output: serde_json::Value,
    pub wall: f64,
    pub cpu: f64,
    pub one_busy: f64,
    pub peak_mib: u64,
}

/// Runs `route.antenna_check` in this process at `threads` on the DEF text.
///
/// # Errors
/// A DEF that does not load or a step that fails.
pub(crate) fn run_ours(libs: &LibSet, text: &str, threads: usize, dir: &Path) -> Result<Ours> {
    let db = load(libs, text)?;
    let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false))
        .map_err(|d| anyhow::anyhow!("registry: {}", d.message))?;
    let mut ctx = Ctx::new(db);
    let cmd = reg
        .command("route.antenna_check")
        .context("route.antenna_check is not registered")?;
    let ratios = dir.join(format!("ours-ratios-{threads}.tsv"));
    let viol = dir.join(format!("ours-violations-{threads}.tsv"));
    let params = serde_json::json!({
        "require": "report",
        "ratios_out": ratios.display().to_string(),
        "violations_out": viol.display().to_string(),
    });
    let start = Instant::now();
    let sampler = Sampler::start(start);
    let (res, p) = craft_kernel::run_at(threads, || timed(|| cmd.run_json(&mut ctx, params)))
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let taken = sampler.finish();
    let output = res.map_err(|d| anyhow::anyhow!("route.antenna_check: {}", d.message))?;
    let (mut one, mut all) = (0u32, 0u32);
    for &(_, n) in &taken {
        all += 1;
        one += u32::from(n <= 1);
    }
    Ok(Ours {
        ratios: std::fs::read_to_string(&ratios)?,
        violations: std::fs::read_to_string(&viol)?,
        output,
        wall: p.wall,
        cpu: p.cpu,
        one_busy: f64::from(one) / f64::from(all.max(1)),
        peak_mib: peak_mib(),
    })
}

/// Whether a ratio of ours agrees with the printed one of the reference.
pub(crate) fn agrees(ours: f64, theirs: f64) -> bool {
    (ours - theirs).abs() <= PRINT_HALF + 1e-6 * theirs.abs() + 1e-9
}

/// The counts of one layer and kind.
#[derive(Default, Clone, Copy)]
struct Counts {
    matched: u64,
    ours_only: u64,
    theirs_only: u64,
    viol_both: u64,
    viol_ours_only: u64,
    viol_theirs_only: u64,
    limit_differs: u64,
    ratio_differs: u64,
}

/// The comparison of two sets of entries.
pub(crate) struct Compared {
    by: BTreeMap<(String, Class), Counts>,
    /// The entries that differ: key, ours, theirs.
    pub differing: Vec<(String, Option<Entry>, Option<Entry>)>,
    /// The largest absolute difference of a ratio.
    pub worst_abs: f64,
    /// The largest relative difference over the ratios of 100 or more.
    pub worst_rel_100: f64,
}

impl Compared {
    fn sum(&self, f: impl Fn(&Counts) -> u64) -> u64 {
        self.by.values().map(f).sum()
    }

    pub(crate) fn matched(&self) -> u64 {
        self.sum(|c| c.matched)
    }

    pub(crate) fn ours_only(&self) -> u64 {
        self.sum(|c| c.ours_only)
    }

    pub(crate) fn theirs_only(&self) -> u64 {
        self.sum(|c| c.theirs_only)
    }

    pub(crate) fn violations_equal(&self) -> bool {
        self.sum(|c| c.viol_ours_only + c.viol_theirs_only) == 0
    }

    pub(crate) fn violations_both(&self) -> u64 {
        self.sum(|c| c.viol_both)
    }

    pub(crate) fn ratio_differs(&self) -> u64 {
        self.sum(|c| c.ratio_differs + c.limit_differs)
    }

    /// The table, one line per layer and kind.
    fn table(&self, layers: &[String]) -> String {
        let mut t = format!(
            "{:<8} {:<16} {:>8} {:>8} {:>8} | {:>6} {:>6} {:>6} | {:>6} {:>6}\n",
            "layer",
            "kind",
            "matched",
            "ours",
            "theirs",
            "v:both",
            "v:ours",
            "v:thrs",
            "ratio!",
            "limit!"
        );
        for l in layers {
            for c in Class::ALL {
                let Some(n) = self.by.get(&(l.clone(), c)) else {
                    continue;
                };
                let _ = writeln!(
                    t,
                    "{:<8} {:<16} {:>8} {:>8} {:>8} | {:>6} {:>6} {:>6} | {:>6} {:>6}",
                    l,
                    c.name(),
                    n.matched,
                    n.ours_only,
                    n.theirs_only,
                    n.viol_both,
                    n.viol_ours_only,
                    n.viol_theirs_only,
                    n.ratio_differs,
                    n.limit_differs
                );
            }
        }
        t
    }
}

/// Compares ours with the reference, entry by entry.
pub(crate) fn compare(ours: &Entries, theirs: &Entries) -> Compared {
    let mut c = Compared {
        by: BTreeMap::new(),
        differing: Vec::new(),
        worst_abs: 0.0,
        worst_rel_100: 0.0,
    };
    let name =
        |k: &(String, String, String, Class)| format!("{} {} {} {}", k.0, k.1, k.2, k.3.name());
    for (k, o) in ours {
        let n = c.by.entry((k.1.clone(), k.3)).or_default();
        if let Some(t) = theirs.get(k) {
            n.matched += 1;
            let d = (o.actual - t.actual).abs();
            c.worst_abs = c.worst_abs.max(d);
            if t.actual.abs() >= 100.0 {
                c.worst_rel_100 = c.worst_rel_100.max(d / t.actual.abs());
            }
            let bad_ratio = !agrees(o.actual, t.actual);
            let bad_limit = !agrees(o.limit, t.limit);
            n.ratio_differs += u64::from(bad_ratio);
            n.limit_differs += u64::from(bad_limit);
            match (o.violated, t.violated) {
                (true, true) => n.viol_both += 1,
                (true, false) => n.viol_ours_only += 1,
                (false, true) => n.viol_theirs_only += 1,
                (false, false) => {}
            }
            if bad_ratio || bad_limit || o.violated != t.violated {
                c.differing.push((name(k), Some(*o), Some(*t)));
            }
        } else {
            n.ours_only += 1;
            n.viol_ours_only += u64::from(o.violated);
            c.differing.push((name(k), Some(*o), None));
        }
    }
    for (k, t) in theirs {
        if !ours.contains_key(k) {
            let n = c.by.entry((k.1.clone(), k.3)).or_default();
            n.theirs_only += 1;
            n.viol_theirs_only += u64::from(t.violated);
            c.differing.push((name(k), None, Some(*t)));
        }
    }
    c
}

fn layer_order(libs: &LibSet) -> Vec<String> {
    libs.layers().iter().map(|l| l.name.clone()).collect()
}

/// The reference's script: the LEF files, the DEF and `check_antennas`.
fn script(tech: &Path, cells: &[PathBuf], def: &Path, report: &Path) -> String {
    let mut t = format!("read_lef {}\n", tech.display());
    for c in cells {
        let _ = writeln!(t, "read_lef {}", c.display());
    }
    let _ = writeln!(t, "read_def {}", def.display());
    let _ = writeln!(
        t,
        "check_antennas -verbose -report_file {}",
        report.display()
    );
    t
}

/// Runs the comparison.
///
/// # Errors
/// A missing input or tool, a failed tool, or a difference between our runs.
pub fn run(root: &Path, o: &Options) -> Result<()> {
    let (tech, cells, lib) = kit_files_of(o.kit, o.tech_lef.as_deref(), &o.cell_lefs)?;
    let libs = libset(&tech, &cells, &lib)?;
    let work = o.out.clone().unwrap_or_else(|| {
        root.join("target/bench/antenna-compare").join(
            o.def
                .file_stem()
                .map_or_else(|| "design".to_owned(), |s| s.to_string_lossy().into_owned()),
        )
    });
    std::fs::create_dir_all(&work)?;
    let work = work.canonicalize()?;
    let text = std::fs::read_to_string(&o.def)
        .with_context(|| format!("cannot read {}", o.def.display()))?;
    println!("load average: {}", load_average());
    let n = o.threads.max(1) as usize;
    let one = run_ours(&libs, &text, 1, &work)?;
    let many = run_ours(&libs, &text, n, &work)?;
    if one.ratios != many.ratios || one.violations != many.violations {
        bail!("route.antenna_check wrote different files at 1 and {n} threads");
    }
    if one.output != many.output {
        bail!("route.antenna_check gave different outputs at 1 and {n} threads");
    }
    println!(
        "ours: {} nets checked, {} violations (files identical at 1 and {n} threads)",
        many.output["nets_checked"], many.output["violations"]
    );
    for (name, r, th) in [("1 thread", &one, 1usize), ("N threads", &many, n)] {
        println!(
            "ours {name:<9} wall {:.3} s  cpu {:.3} s  efficiency {:.2}  one-thread share {:.2}  peak RSS of the process {} MiB",
            r.wall,
            r.cpu,
            r.cpu / (r.wall * th as f64).max(1e-9),
            r.one_busy,
            r.peak_mib
        );
    }
    let (ours_entries, other_models) = parse_ratios(&many.ratios)?;
    if other_models > 0 {
        println!(
            "ours: {other_models} rows of other oxide models left out (the reference reads the default model)"
        );
    }
    let step_violations = many.output["violations"].as_u64().unwrap_or(0);
    let from_rows = ours_entries.values().filter(|e| e.violated).count() as u64;
    if other_models == 0 && step_violations != from_rows {
        bail!("the step counts {step_violations} violations, its ratios file {from_rows}");
    }
    if o.ours_only {
        return Ok(());
    }
    let report = if let Some(r) = &o.report {
        r.clone()
    } else {
        let report = work.join("openroad-antennas.txt");
        let bin = env_dir("SC_OPENROAD")?.join("bin/openroad");
        let tcl = work.join("openroad-antennas.tcl");
        std::fs::write(&tcl, script(&tech, &cells, &o.def.canonicalize()?, &report))?;
        let argv = [
            bin.display().to_string(),
            "-no_init".to_owned(),
            "-no_splash".to_owned(),
            "-exit".to_owned(),
            tcl.display().to_string(),
        ];
        let exe = std::env::current_exe()?;
        let (m, log) = crate::pulp::proc::measure(
            &exe,
            &work,
            &work,
            "openroad-antennas",
            o.timeout_s.unwrap_or(1800),
            o.mem_cap_gib.unwrap_or(16),
            &argv,
        )?;
        if m.exit_code != Some(0) {
            bail!(
                "OpenROAD failed ({m:?}); log {}:\n{}",
                log.display(),
                crate::pulp::proc::tail(&log, 30)
            );
        }
        println!(
            "reference: wall {:.3} s  peak RSS {} MiB (reading the design included)",
            m.wall_s,
            m.max_rss_kib / 1024
        );
        report
    };
    let theirs = parse_report(
        &std::fs::read_to_string(&report)
            .with_context(|| format!("cannot read {}", report.display()))?,
    )?;
    let c = compare(&ours_entries, &theirs);
    print!("{}", c.table(&layer_order(&libs)));
    println!(
        "entries: {} matched, {} ours-only, {} theirs-only; violations: {} in both, {} ours-only, {} theirs-only",
        c.matched(),
        c.ours_only(),
        c.theirs_only(),
        c.violations_both(),
        c.sum(|x| x.viol_ours_only),
        c.sum(|x| x.viol_theirs_only)
    );
    println!(
        "ratios and limits beyond the printed digit: {}; worst absolute difference {:.6} (print step {}); worst relative difference over ratios of 100 or more {:.2e}",
        c.ratio_differs(),
        c.worst_abs,
        2.0 * PRINT_HALF,
        c.worst_rel_100
    );
    let mut diff = String::from(
        "entry\tours_actual\tours_limit\tours_violated\ttheirs_actual\ttheirs_limit\ttheirs_violated\n",
    );
    for (k, o, t) in &c.differing {
        let f = |e: &Option<Entry>| {
            e.map_or_else(
                || "-\t-\t-".to_owned(),
                |e| format!("{}\t{}\t{}", e.actual, e.limit, e.violated),
            )
        };
        let _ = writeln!(diff, "{k}\t{}\t{}", f(o), f(t));
    }
    std::fs::write(work.join("diff.tsv"), diff)?;
    if c.ours_only() + c.theirs_only() > 0 || c.ratio_differs() > 0 || !c.violations_equal() {
        bail!(
            "the checkers disagree on {} entries (list: {})",
            c.differing.len(),
            work.join("diff.tsv").display()
        );
    }
    println!("agreement: the entries, the violations and the printed ratios are equal");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPORT: &str = "Net: n1\n  Pin:   u1/A (cell)\n    Layer: met1\n      Partial area ratio:    1.50\n      Required ratio:    0.00 (Gate area) \n      Cumulative area ratio:    2.25\n      Required ratio:    2.00 (Cumulative area) (VIOLATED)\n      Partial area ratio:   10.00\n      Required ratio:  400.00 (Side area) \n      Cumulative area ratio:   12.00\n      Required ratio:    0.00 (Cumulative side area) \n\n    Layer: via\n      Partial area ratio:    0.05\n      Required ratio:    6.00 (Gate area) \n      Cumulative area ratio:    0.10\n      Required ratio:    0.00 (Cumulative area) \n\n\n";

    fn key(layer: &str, c: Class) -> (String, String, String, Class) {
        ("n1".into(), layer.into(), "u1/A".into(), c)
    }

    #[test]
    fn the_report_is_read_by_net_layer_gate_and_kind() {
        let e = parse_report(REPORT).unwrap();
        assert_eq!(e.len(), 6);
        let car = e[&key("met1", Class::Car)];
        assert_eq!((car.actual, car.limit, car.violated), (2.25, 2.0, true));
        assert!(!e[&key("met1", Class::Par)].violated);
        assert_eq!(e[&key("met1", Class::Psr)].limit, 400.0);
        assert_eq!(e[&key("via", Class::Par)].limit, 6.0);
        assert!(parse_report("Net: a\n  Pin:   x/A (c)\n    Layer: m\n      oops\n").is_err());
        assert!(parse_report("").is_err());
    }

    #[test]
    fn names_with_escaped_brackets_are_the_names_of_the_design() {
        let t = REPORT
            .replace("Net: n1", "Net: bus\\[3\\]")
            .replace("u1/A", "r\\[0\\]$_DFF_/D");
        let e = parse_report(&t).unwrap();
        assert!(e.contains_key(&(
            "bus[3]".into(),
            "met1".into(),
            "r[0]$_DFF_/D".into(),
            Class::Par
        )));
    }

    #[test]
    fn our_rows_of_the_lowest_model_are_the_entries() {
        let t = "net\tlayer\toxide\tgate\tgate_um2\tdiff_um2\tpar\tpar_limit\tpsr\tpsr_limit\tcar\tcar_limit\tcsr\tcsr_limit\n\
                 n1\tmet1\t1\tu1/A\t1\t0\t1.5\t-\t10\t400\t3\t2\t12\t-\n\
                 b\\[1\\]\tmet1\t1\tr[1]/D\t1\t0\t1.5\t-\t10\t400\t3\t2\t12\t-\n\
                 n1\tmet1\t2\tu1/A\t1\t0\t1.5\t-\t10\t400\t3\t2\t12\t-\n";
        let (e, other) = parse_ratios(t).unwrap();
        assert_eq!(other, 1);
        assert_eq!(e.len(), 8);
        assert!(e.contains_key(&("b[1]".into(), "met1".into(), "r[1]/D".into(), Class::Par)));
        assert!(e[&key("met1", Class::Car)].violated);
        assert!(!e[&key("met1", Class::Psr)].violated);
        let par = &e[&key("met1", Class::Par)];
        assert!(par.limit == 0.0 && !par.violated, "a dash is no limit");
        assert!(parse_ratios("h\nn1\tmet1\n").is_err());
    }

    /// The pinned case: the report of `check_antennas -verbose` on the routed fixture (source
    /// and command in the `README.md` next to it) against ours at 1 and 4 threads, with no
    /// reference tool.
    #[test]
    fn the_pinned_report_agrees_with_ours_at_any_thread_count() {
        let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("..");
        let dir = root.join("bench/reference/routed-def");
        let text = std::fs::read_to_string(dir.join("routed.def")).unwrap();
        let theirs =
            parse_report(&std::fs::read_to_string(dir.join("antenna-report.txt")).unwrap())
                .unwrap();
        // The LEF files of the PDK package (`nix develop` sets it); the report was written from
        // the platform copy of the same cells.
        let hd = craft_testdata::sky130_hd();
        let mut cells: Vec<PathBuf> = std::fs::read_dir(hd.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let libs = libset(
            &hd.join("sky130_fd_sc_hd__nom.tlef"),
            &cells,
            &hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        )
        .unwrap();
        let tmp = std::env::temp_dir().join(format!("sc-antenna-compare-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let one = run_ours(&libs, &text, 1, &tmp).unwrap();
        let four = run_ours(&libs, &text, 4, &tmp).unwrap();
        std::fs::remove_dir_all(&tmp).unwrap();
        assert_eq!(one.ratios, four.ratios);
        assert_eq!(one.violations, four.violations);
        let (ours, other) = parse_ratios(&four.ratios).unwrap();
        assert_eq!(other, 0);
        let c = compare(&ours, &theirs);
        assert!(c.matched() > 1000, "{}", c.matched());
        assert_eq!(
            (c.ours_only(), c.theirs_only()),
            (0, 0),
            "{:?}",
            c.differing
        );
        assert_eq!(c.ratio_differs(), 0, "{:?}", c.differing);
        assert!(c.violations_equal());
        assert!(four.output["nets_checked"].as_u64().unwrap() > 10);
        // The control: a limit of ours that is lowered is a difference.
        let mut low = ours.clone();
        for e in low.values_mut() {
            if e.limit != 0.0 {
                e.limit *= 0.5;
            }
        }
        assert!(compare(&low, &theirs).ratio_differs() > 0);
    }

    #[test]
    fn a_difference_beyond_the_printed_digit_is_found() {
        let theirs = parse_report(REPORT).unwrap();
        let mut ours = theirs.clone();
        // Within the printed digit: equal.
        ours.get_mut(&key("met1", Class::Par)).unwrap().actual = 1.504;
        assert_eq!(compare(&ours, &theirs).ratio_differs(), 0);
        // Beyond it.
        ours.get_mut(&key("met1", Class::Par)).unwrap().actual = 1.52;
        let c = compare(&ours, &theirs);
        assert_eq!(c.ratio_differs(), 1);
        assert!(c.worst_abs > 0.019);
        // A violation only ours has.
        let mut ours = theirs.clone();
        ours.get_mut(&key("met1", Class::Psr)).unwrap().violated = true;
        assert!(!compare(&ours, &theirs).violations_equal());
        // An entry only one side has.
        let mut ours = theirs.clone();
        ours.remove(&key("via", Class::Car));
        let c = compare(&ours, &theirs);
        assert_eq!((c.ours_only(), c.theirs_only()), (0, 1));
    }
}
