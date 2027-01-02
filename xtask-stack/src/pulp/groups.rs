//! `bench corpus groups`: the worst setup slack of each endpoint group of a synthesised design
//! after the sizing and buffering of the placed flow, with no wires.
//!
//! One worst slack hides a change of synthesis: it is the slack of the slowest cone only, and
//! before the cells are sized it moves by more than the cones differ. This command takes a
//! variant through the corpus flow up to the placed pins (`pins`: synthesis, floorplan, the first
//! global placement, the pins), then runs `optimize` with the phases `design_rules`, `rebuffer`
//! and `setup` only, with `timing.wire = "none"`, and `timing.report` for the slack of every
//! endpoint. The endpoints are grouped by the hierarchy name of their register or port without
//! the bit index ([`group_of`]), and each group is reported with its worst slack.
//!
//! The slack of a group moves from one clock period to the next by more than a small change
//! of synthesis moves it, so the command takes several periods and reports, for each group,
//! the median over the runs of the period less its worst slack ([`achieved`]).
//!
//! The placement is there for the contract of `optimize`, which needs a placed design (its
//! buffers get a position); with no wire model no delay depends on it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use super::endpoints;
use super::pnr;

/// The last step of the corpus flow the command runs: the pins are placed, so every pin of the
/// design has a position.
pub(crate) const LAST_STEP: &str = "pins";

/// The phases of `optimize` the command runs: those of its preset for a placed design without
/// the restructuring and the area recovery.
pub(crate) const PHASES: [&str; 3] = ["design_rules", "rebuffer", "setup"];

/// The knobs of the sizing run besides those of the flow: no wire model, and no pass that
/// changes the structure of the logic or gives slack back for area.
pub(crate) const SETS: [&str; 4] = [
    "timing.wire=\"none\"",
    "opt.restructure.enabled=false",
    "opt.remap_timing.enabled=false",
    "opt.recovery.enabled=false",
];

/// What the command takes besides the options of the flow run.
pub(crate) struct Args {
    /// The run folder (`--run-dir`).
    pub run_dir: PathBuf,
    /// The groups printed (`--top`).
    pub top: usize,
    /// The clock periods in ps (`--period-ps`); none: the period of the manifest, one run.
    pub periods: Vec<u64>,
}

/// A group over the runs at several periods: the period less the worst slack of the group in
/// each run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Achieved {
    /// The name of the group.
    pub name: String,
    /// The median over the runs of the period less the worst slack, in ps.
    pub median_ps: f64,
    /// The least of the runs.
    pub min_ps: f64,
    /// The largest of the runs.
    pub max_ps: f64,
    /// The runs that have the group.
    pub runs: usize,
}

/// The median of `v`, which is not empty: the middle value, or the mean of the two middle ones.
fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        f64::midpoint(v[n / 2 - 1], v[n / 2])
    }
}

/// The achieved period of each group over `runs` (the period of a run in ps and its groups),
/// the longest median first, ties by name.
pub(crate) fn achieved(runs: &[(u64, Vec<Group>)]) -> Vec<Achieved> {
    let mut by: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    for (period, groups) in runs {
        for g in groups {
            #[allow(
                clippy::cast_precision_loss,
                reason = "a period in ps is far below 2^53"
            )]
            let period_ps = *period as f64;
            by.entry(&g.name).or_default().push(period_ps - g.worst_ps);
        }
    }
    let mut out: Vec<Achieved> = by
        .into_iter()
        .map(|(name, mut v)| Achieved {
            name: name.to_owned(),
            median_ps: median(&mut v),
            min_ps: v[0],
            max_ps: v[v.len() - 1],
            runs: v.len(),
        })
        .collect();
    out.sort_by(|a, b| {
        b.median_ps
            .total_cmp(&a.median_ps)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// The table of the first `top` groups over several periods.
pub(crate) fn achieved_table(rows: &[Achieved], top: usize) -> String {
    let mut t = String::from("achieved_ps\tmin_ps\tmax_ps\truns\tgroup\n");
    for a in rows.iter().take(top) {
        let _ = writeln!(
            t,
            "{:.1}\t{:.1}\t{:.1}\t{}\t{}",
            a.median_ps, a.min_ps, a.max_ps, a.runs, a.name
        );
    }
    t
}

/// One endpoint group.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Group {
    /// The name: the endpoint without its pin and bit index.
    pub name: String,
    /// The worst setup slack of its endpoints, in ps.
    pub worst_ps: f64,
    /// The endpoint that has it (the first by name on a tie).
    pub worst_endpoint: String,
    /// Its endpoints with a slack.
    pub endpoints: usize,
    /// Those with a slack below 0.
    pub violating: usize,
    /// The sum of the slacks below 0, in ps.
    pub tns_ps: f64,
}

/// The group of endpoint `name` of `endpoint_slacks.tsv`: the name without the pin (the part
/// after the last `/` when the part before it is an instance), without every bit index
/// (`[3]`), without the `_reg` the map gives a sequential cell and without a trailing number
/// (`clock_gate_12`, `stage_3`), so the numbered copies of one thing are one group. A port
/// `data_o[3]` is in the group `data_o`; the flop `u/a/q_reg[3]/D` and the flop
/// `u/a/g[2].q_reg[3][1]/D` are in `u/a/q` and `u/a/g.q`; the clock gates
/// `clock_gate_7_reg/D` are in `clock_gate`.
pub(crate) fn group_of(name: &str) -> String {
    // A port has no pin: its name has no `/`, or it ends with an index.
    let inst = match name.rsplit_once('/') {
        Some((inst, pin)) if !pin.ends_with(']') && !inst.is_empty() => inst,
        _ => name,
    };
    let mut out = String::with_capacity(inst.len());
    let mut rest = inst;
    while let Some(open) = rest.find('[') {
        let Some(len) = rest[open..].find(']') else {
            break;
        };
        let inner = &rest[open + 1..open + len];
        out.push_str(&rest[..open]);
        if inner.is_empty() || !inner.bytes().all(|c| c.is_ascii_digit()) {
            out.push_str(&rest[open..=open + len]);
        }
        rest = &rest[open + len + 1..];
    }
    out.push_str(rest);
    if let Some(flop) = out.strip_suffix("_reg") {
        let len = flop.len();
        out.truncate(len);
    }
    let digits = out.bytes().rev().take_while(u8::is_ascii_digit).count();
    if digits > 0 && digits < out.len() && out.as_bytes()[out.len() - digits - 1] == b'_' {
        out.truncate(out.len() - digits - 1);
    }
    out
}

/// The groups of the endpoint slacks `slacks` (ns by endpoint, as [`endpoints::parse_ours`]
/// gives them), the worst group first, ties by name.
pub(crate) fn groups(slacks: &BTreeMap<String, f64>) -> Vec<Group> {
    let mut by: BTreeMap<String, Group> = BTreeMap::new();
    for (name, &ns) in slacks {
        let ps = ns * 1000.0;
        let key = group_of(name);
        let g = by.entry(key.clone()).or_insert_with(|| Group {
            name: key,
            worst_ps: f64::INFINITY,
            worst_endpoint: String::new(),
            endpoints: 0,
            violating: 0,
            tns_ps: 0.0,
        });
        g.endpoints += 1;
        if ps < 0.0 {
            g.violating += 1;
            g.tns_ps += ps;
        }
        if ps < g.worst_ps {
            g.worst_ps = ps;
            g.worst_endpoint.clone_from(name);
        }
    }
    let mut v: Vec<Group> = by.into_values().collect();
    v.sort_by(|a, b| {
        a.worst_ps
            .total_cmp(&b.worst_ps)
            .then_with(|| a.name.cmp(&b.name))
    });
    v
}

/// The table of the first `top` groups.
pub(crate) fn table(groups: &[Group], top: usize) -> String {
    let mut t = String::from("worst_ps\tendpoints\tviolating\ttns_ps\tgroup\n");
    for g in groups.iter().take(top) {
        let _ = writeln!(
            t,
            "{:.1}\t{}\t{}\t{:.0}\t{}",
            g.worst_ps, g.endpoints, g.violating, g.tns_ps, g.name
        );
    }
    t
}

/// The script of the sizing run: the checkpoint of the flow, the three phases, the report.
fn script(checkpoint: &Path, out: &Path) -> String {
    format!(
        "checkpoint.load {{{}}}\noptimize -phases {{{}}} -label size\ntiming.report -out_dir {{{}}} -summary true -paths_txt false -paths_json false -paths 0 -points false -paths_per_endpoint 1 -digits 4 -fanout false -cap false -nets false -endpoint_slacks setup -slack_bins {{}} -label report\n",
        checkpoint.display(),
        PHASES.join(" "),
        out.display()
    )
}

/// The `--set` arguments of the flow of a variant (`sets.txt` of its folder: one argument a
/// line), then those of the sizing run and the thread count.
fn set_args(variant_dir: &Path, threads: u32) -> Result<Vec<String>> {
    let path = variant_dir.join("sets.txt");
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    let mut a: Vec<String> = text.lines().map(str::to_owned).collect();
    for s in SETS {
        a.extend(["--set".to_owned(), s.to_owned()]);
    }
    a.extend(["--set".to_owned(), format!("run.threads={threads}")]);
    Ok(a)
}

/// Sizes the design of `variant` in the run folder and gives its groups.
fn size_and_group(
    sc: &Path,
    o: &pnr::Options,
    run_dir: &Path,
    variant: &str,
) -> Result<Vec<Group>> {
    let vdir = run_dir.join(variant);
    let flow = vdir.join(format!("t{}", o.threads));
    let checkpoint = flow
        .join(format!("run-{LAST_STEP}"))
        .join("checkpoints")
        .join(format!("{LAST_STEP}.sckpt"));
    if !checkpoint.is_file() {
        bail!(
            "{variant}: the flow did not reach the step `{LAST_STEP}` (no {})",
            checkpoint.display()
        );
    }
    let dir = vdir.join("groups");
    std::fs::create_dir_all(&dir)?;
    let script_path = dir.join("size.tcl");
    std::fs::write(&script_path, script(&checkpoint, &dir.join("timing")))?;
    let log = std::fs::File::create(dir.join("size.log"))?;
    let status = std::process::Command::new(sc)
        .arg("run")
        .arg(&script_path)
        .args(["--color", "never", "--run-dir"])
        .arg(dir.join("run"))
        .args(set_args(&vdir, o.threads)?)
        .stdout(log.try_clone()?)
        .stderr(log)
        .status()
        .with_context(|| sc.display().to_string())?;
    if !status.success() {
        bail!(
            "{variant}: the sizing run failed ({status}); see {}",
            dir.join("size.log").display()
        );
    }
    let tsv = dir.join("timing").join("endpoint_slacks.tsv");
    let file = std::fs::File::open(&tsv).with_context(|| tsv.display().to_string())?;
    let slacks = endpoints::parse_ours(std::io::BufReader::new(file))?;
    let g = groups(&slacks);
    std::fs::write(dir.join("groups.tsv"), table(&g, usize::MAX))?;
    std::fs::write(
        dir.join("groups.json"),
        serde_json::to_string_pretty(&g)? + "\n",
    )?;
    Ok(g)
}

/// Runs the flow of `o` up to [`LAST_STEP`] at each period, sizes each variant and prints its
/// groups; with several periods also the achieved period of each group over the runs.
///
/// # Errors
/// Those of the flow run, a variant that did not reach the step, a sizing run that failed and
/// an endpoint file that cannot be read.
pub(crate) fn run(root: &Path, o: &pnr::Options, args: &Args) -> Result<()> {
    let sc = match &o.arm.sc {
        Some(p) => std::fs::canonicalize(p).with_context(|| format!("--sc {}", p.display()))?,
        None => crate::sc_tools::sc_binary(root)?,
    };
    // One run folder for each period, so the rows of two runs never mix.
    let runs: Vec<(Option<u64>, PathBuf)> = match args.periods.as_slice() {
        [] => vec![(None, args.run_dir.clone())],
        [p] => vec![(Some(*p), args.run_dir.clone())],
        many => many
            .iter()
            .map(|p| (Some(*p), args.run_dir.join(format!("p{p}"))))
            .collect(),
    };
    let mut by_variant: BTreeMap<&str, Vec<(u64, Vec<Group>)>> = BTreeMap::new();
    for (period, dir) in &runs {
        let mut at = o.clone();
        at.period_ps = *period;
        at.logs = Some(dir.clone());
        pnr::run_flow(root, &at)?;
        for v in &o.variants {
            let g = size_and_group(&sc, &at, dir, v)?;
            let worst = g.first().map_or(f64::NAN, |g| g.worst_ps);
            let violating: usize = g.iter().map(|g| g.violating).sum();
            let at_period = period.map_or_else(String::new, |p| format!(" at {p} ps"));
            println!(
                "{v}{at_period}: {} endpoint groups, worst setup slack {worst:.1} ps, {violating} violating endpoints, phases {}, no wires",
                g.len(),
                PHASES.join(" ")
            );
            print!("{}", table(&g, args.top));
            println!(
                "all groups: {}",
                dir.join(v).join("groups/groups.tsv").display()
            );
            if let Some(p) = period {
                by_variant.entry(v).or_default().push((*p, g));
            }
        }
    }
    if runs.len() > 1 {
        for (v, rows) in &by_variant {
            let a = achieved(rows);
            println!(
                "{v}: achieved period by group (the period less the worst slack), median of {} periods",
                rows.len()
            );
            print!("{}", achieved_table(&a, args.top));
            let file = args.run_dir.join(format!("{v}.achieved.tsv"));
            std::fs::write(&file, achieved_table(&a, usize::MAX))?;
            println!("all groups: {}", file.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_endpoint_is_grouped_by_its_register_without_the_bit() {
        assert_eq!(group_of("u/a/q_reg[3]/D"), "u/a/q");
        assert_eq!(group_of("u/a/g[2].q_reg[3][1]/D"), "u/a/g.q");
        assert_eq!(group_of("u/a/valid_q_reg/D"), "u/a/valid_q");
        assert_eq!(group_of("u/a/q_reg[3]/SETN"), "u/a/q");
        // A port, with and without an index, and a port whose name has a `/`.
        assert_eq!(group_of("data_o[17]"), "data_o");
        assert_eq!(group_of("ready_o"), "ready_o");
        assert_eq!(group_of("a/b[2]"), "a/b");
        // A trailing number goes, with and without `_reg`; a number inside stays.
        assert_eq!(group_of("clock_gate_12/ENA"), "clock_gate");
        assert_eq!(group_of("clock_gate_12_reg/D"), "clock_gate");
        assert_eq!(group_of("u/stage_3_reg[1]/D"), "u/stage");
        assert_eq!(group_of("u/a_reg.b_reg[1]/D"), "u/a_reg.b");
        assert_eq!(group_of("u/12_reg/D"), "u/12");
        assert_eq!(group_of("u/ram_4k/D"), "u/ram_4k");
        assert_eq!(group_of("u/gate_7/E"), "u/gate");
        // An index that is no number is part of the name.
        assert_eq!(group_of("u/g[a].q_reg[1]/D"), "u/g[a].q");
        assert_eq!(group_of("u/q_reg[1/D"), "u/q_reg[1");
    }

    fn slacks(rows: &[(&str, f64)]) -> BTreeMap<String, f64> {
        rows.iter().map(|(n, s)| ((*n).to_owned(), *s)).collect()
    }

    #[test]
    fn groups_carry_the_worst_slack_the_counts_and_the_total() {
        let g = groups(&slacks(&[
            ("u/a_reg[0]/D", -0.010),
            ("u/a_reg[1]/D", -0.030),
            ("u/a_reg[2]/D", 0.005),
            ("u/b_reg[0]/D", -0.020),
            ("out[0]", 0.100),
            ("out[1]", 0.050),
        ]));
        assert_eq!(g.len(), 3);
        assert_eq!(g[0].name, "u/a");
        assert!((g[0].worst_ps + 30.0).abs() < 1e-9);
        assert_eq!(g[0].worst_endpoint, "u/a_reg[1]/D");
        assert_eq!((g[0].endpoints, g[0].violating), (3, 2));
        assert!((g[0].tns_ps + 40.0).abs() < 1e-9);
        assert_eq!(g[1].name, "u/b");
        assert_eq!((g[1].endpoints, g[1].violating), (1, 1));
        assert_eq!(g[2].name, "out");
        assert!((g[2].worst_ps - 50.0).abs() < 1e-9);
        assert_eq!((g[2].violating, g[2].tns_ps), (0, 0.0));
    }

    #[test]
    fn groups_with_one_slack_are_in_name_order_and_the_table_is_cut() {
        let g = groups(&slacks(&[
            ("z_reg[0]/D", -0.001),
            ("a_reg[0]/D", -0.001),
            ("m", 0.0),
        ]));
        let names: Vec<&str> = g.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["a", "z", "m"]);
        let t = table(&g, 2);
        assert_eq!(
            t,
            "worst_ps\tendpoints\tviolating\ttns_ps\tgroup\n-1.0\t1\t1\t-1\ta\n-1.0\t1\t1\t-1\tz\n"
        );
    }

    #[test]
    fn the_achieved_period_is_the_median_over_the_runs() {
        let run = |p: u64, a: f64, b: f64| {
            (
                p,
                groups(&slacks(&[("u/a_reg[0]/D", a), ("u/b_reg[0]/D", b)])),
            )
        };
        // a: 110, 130, 120 ps; b: 150, 90 ps and absent from the third run.
        let mut runs = vec![run(100, -0.010, -0.050), run(102, -0.028, 0.012)];
        runs.push((104, groups(&slacks(&[("u/a_reg[0]/D", -0.016)]))));
        let a = achieved(&runs);
        assert_eq!(a.len(), 2);
        assert_eq!((a[0].name.as_str(), a[0].runs), ("u/a", 3));
        assert!((a[0].median_ps - 120.0).abs() < 1e-9);
        assert!((a[0].min_ps - 110.0).abs() < 1e-9 && (a[0].max_ps - 130.0).abs() < 1e-9);
        assert_eq!((a[1].name.as_str(), a[1].runs), ("u/b", 2));
        assert!((a[1].median_ps - 120.0).abs() < 1e-9);
        assert!((a[1].min_ps - 90.0).abs() < 1e-9 && (a[1].max_ps - 150.0).abs() < 1e-9);
        assert_eq!(
            achieved_table(&a, 1),
            "achieved_ps\tmin_ps\tmax_ps\truns\tgroup\n120.0\t110.0\t130.0\t3\tu/a\n"
        );
    }

    #[test]
    fn the_sizing_run_has_no_wires_and_no_restructuring() {
        let s = script(Path::new("/r/pins.sckpt"), Path::new("/r/timing"));
        assert!(s.starts_with("checkpoint.load {/r/pins.sckpt}\n"));
        assert!(s.contains("optimize -phases {design_rules rebuffer setup} "));
        assert!(!s.contains("restructure") && !s.contains("recovery"));
        assert!(s.contains("-endpoint_slacks setup"));
        assert!(SETS.contains(&"timing.wire=\"none\""));
        assert!(SETS.contains(&"opt.restructure.enabled=false"));
        assert!(SETS.contains(&"opt.remap_timing.enabled=false"));
    }

    #[test]
    fn the_sets_of_the_flow_come_first() {
        let dir = std::env::temp_dir().join(format!("sc-groups-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("sets.txt"), "--set\nsynth.dont_use=[\"X*\"]\n").unwrap();
        let a = set_args(&dir, 4).unwrap();
        assert_eq!(&a[..2], ["--set", "synth.dont_use=[\"X*\"]"]);
        assert_eq!(a[a.len() - 1], "run.threads=4");
        assert_eq!(a.len(), 2 + 2 * SETS.len() + 2);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(set_args(&dir, 4).is_err());
    }
}
