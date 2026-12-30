//! `cargo xtask bench ref-synth --design NAME`: the pinned gate-level designs of the M1a gates.
//!
//! A design of `bench/designs.toml` (inputs in the entry of the same name in
//! `bench/reference/synth.toml`) is synthesised twice with the
//! reference script (the netlists must be byte-identical) into `out/designs/<name>/netlist.v`.
//! The golden form of the RTL is checked against the netlist with kepler-formal (`-v sec`,
//! within a time limit; a timeout is a result, not an error). `OpenSTA` times the netlist with the
//! SDC of `bench/designs/<name>/`, and the release `siliconcraft` binary times it in the
//! `correlate` delay mode with `timing.report`, without wires. Nothing is tuned: the numbers are
//! printed side by side. Every tool runs as a separate process. Netlists and logs stay under
//! `out/`, which is not tracked.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::pinned::{Clock, PINNED, Pinned, PinnedFile};
use crate::pulp::kit_table::{CONFIG, Config, Design, run_script};
use crate::pulp::proc::yosys;
use crate::ref_synth::{GOLDEN, synthesise};
use crate::sc_tools::{build_sclib, nix_rev, repo_commit, sc, sc_binary};
use crate::sec_cmd::{
    SecCtx, SecTools, load_sec_config, negative_control_result, perturb, sec_job, sec_reset_args,
};
use crate::sta_text::{Timing, parse_sta, parse_summary, run_sta, sta_script, timing_notes};
use crate::synth_area::count_cells;

/// The environment of the run.
struct Tools {
    root: PathBuf,
    yosys: PathBuf,
    kepler: PathBuf,
    ric3: PathBuf,
    sta: PathBuf,
    hd: PathBuf,
    /// The release `siliconcraft` and the library it loads, rebuilt in this run.
    sc: PathBuf,
    sclib: PathBuf,
}

/// How a sequential equivalence run ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Sec {
    Proved(String),
    Difference,
    /// Some outputs proved, the rest inconclusive; the text says how many and, when the tool
    /// names it, that it cannot model a cell.
    Partial(String),
    TimedOut(u64),
    Other(String),
}

/// The verdict in the text of kepler-formal's sequential check.
pub fn sec_verdict(text: &str) -> Sec {
    if let Some(l) = text
        .lines()
        .find(|l| l.contains("No binary-defined difference was found"))
    {
        return Sec::Proved(l.rsplit("] ").next().unwrap_or(l).trim().to_owned());
    }
    if text.contains("] Difference was found") {
        return Sec::Difference;
    }
    if let Some(l) = text.lines().find(|l| l.contains("SEC partially proved")) {
        let mut why = l.rsplit("] ").next().unwrap_or(l).trim().to_owned();
        if text.contains("opaque internal cell") {
            why.push_str(" (the tool has no model of a library cell, see its log)");
        }
        return Sec::Partial(why);
    }
    let last = text.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("");
    let mut why = last.rsplit("] ").next().unwrap_or(last).trim().to_owned();
    if text.contains("cone crosses clock domains") {
        why.push_str(" (a next-state cone crosses clock domains)");
    }
    Sec::Other(why)
}

/// Runs `cmd` with its output in `log`, killing it after `limit`. Returns the log text, or
/// `None` on a timeout.
fn run_limited(mut cmd: Command, log: &Path, limit: Duration) -> Result<Option<String>> {
    let file = std::fs::File::create(log)?;
    let mut child = cmd
        .stdout(Stdio::from(file.try_clone()?))
        .stderr(Stdio::from(file))
        .spawn()
        .context("cannot start the process")?;
    #[allow(clippy::disallowed_methods, reason = "a time limit, not a result")]
    let start = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            return Ok(Some(
                String::from_utf8_lossy(&std::fs::read(log)?).into_owned(),
            ));
        }
        if start.elapsed() >= limit {
            child.kill()?;
            child.wait()?;
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Sequential equivalence of `a` against `b`.
fn sec(t: &Tools, d: &Design, dir: &Path, a: &Path, b: &Path, limit: u64) -> Result<Sec> {
    let lib = t.hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    let mut cmd = Command::new(&t.kepler);
    cmd.current_dir(dir)
        .args(["-verilog", "-v", "sec", "--sec-reset-cycles", "1"])
        .args(sec_reset_args(&d.reset))
        .args([a, b, &lib]);
    let log = dir.join("kepler.log");
    Ok(match run_limited(cmd, &log, Duration::from_secs(limit))? {
        Some(text) => sec_verdict(&text),
        None => Sec::TimedOut(limit),
    })
}

/// The flow file of `siliconcraft`: library, netlist, constraints, report.
fn flow_text(sclib: &Path, netlist: &Path, sdc: &Path, report: &Path) -> String {
    format!(
        "[[step]]\npath = \"load\"\ncommand = \"lib.load\"\nparams = {{ corner = \"tt\", \
         sclib = [\"{sclib}\"] }}\n\n\
         [[step]]\npath = \"netlist\"\ncommand = \"io.read_verilog\"\nparams = {{ files = \
         [\"{nl}\"] }}\n\n\
         [[step]]\npath = \"constraints\"\ncommand = \"io.read_sdc\"\nparams = {{ files = \
         [\"{sdc}\"] }}\n\n\
         [[step]]\npath = \"report\"\ncommand = \"timing.report\"\nparams = {{ out_dir = \
         \"{rep}\", paths = 1, digits = 4, fanout = false, cap = false, nets = false, summary = true, paths_txt = true, paths_json = true, points = true, paths_per_endpoint = 1, endpoint_slacks = \"none\", \
         slack_bins = [] }}\n",
        sclib = sclib.display(),
        nl = netlist.display(),
        sdc = sdc.display(),
        rep = report.display(),
    )
}

/// The timing of `siliconcraft` in one delay mode.
fn ours(
    bin: &Path,
    sclib: &Path,
    dir: &Path,
    netlist: &Path,
    sdc: &Path,
    mode: &str,
) -> Result<Timing> {
    let work = dir.join(format!("sc-{mode}"));
    if work.exists() {
        std::fs::remove_dir_all(&work)?;
    }
    std::fs::create_dir_all(&work)?;
    let report = work.join("report");
    let flow = work.join("flow.toml");
    std::fs::write(&flow, flow_text(sclib, netlist, sdc, &report))?;
    let output = sc(
        bin,
        &[
            "run".into(),
            flow.display().to_string(),
            "--run-dir".into(),
            work.join("run").display().to_string(),
            "--set".into(),
            format!("timing.delay_calc={mode}"),
        ],
    )?;
    std::fs::write(work.join("sc.log"), &output)?;
    let text = std::fs::read_to_string(report.join("summary.txt"))?;
    let mut timing = parse_summary(&text)
        .with_context(|| format!("no (total) rows or counts in the summary:\n{text}"))?;
    timing.notes = timing_notes(&output);
    Ok(timing)
}

fn tools(root: &Path) -> Result<Tools> {
    let hd = std::env::var_os("SC_SKY130_HD")
        .map(PathBuf::from)
        .context("SC_SKY130_HD is not set (run inside `nix develop .#ref`)")?;
    let sc = sc_binary(root)?;
    let sclib = build_sclib(root, &hd, &sc)?;
    Ok(Tools {
        root: root.to_path_buf(),
        yosys: crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?,
        kepler: crate::reference::binary("kepler-formal", "SC_KEPLER", "bin/kepler-formal")?,
        ric3: crate::reference::binary("rIC3", "SC_RIC3", "bin/ric3")?,
        sta: crate::reference::binary("OpenSTA", "SC_OPENSTA", "bin/sta")?,
        hd,
        sc,
        sclib,
    })
}

const HEADER: &str = "design         tool                setup worst    setup TNS  violators   \
                      hold worst  endpoints  timed s/h      not timed s/h";

fn row(name: &str, who: &str, t: &Timing) -> String {
    let viol = t
        .setup_violators
        .map_or_else(String::new, |v| format!("{v}"));
    let c = &t.counts;
    format!(
        "{name:<14} {who:<18} {:>12.4} {:>12.4} {viol:>10} {:>12.4} {:>10} {:>9}/{:<9} {:>9}/{}",
        t.setup_worst,
        t.setup_tns,
        t.hold_worst,
        c.endpoints,
        c.timed_setup,
        c.timed_hold,
        c.endpoints.saturating_sub(c.timed_setup),
        c.endpoints.saturating_sub(c.timed_hold),
    )
}

/// The `siliconcraft` diagnostics of a row, one indented line each.
fn print_notes(t: &Timing) {
    for n in &t.notes {
        let short: String = n.chars().take(240).collect();
        println!("    {short}");
    }
}

/// The design `name` of the configuration, its SDC and its output folder (created empty).
fn prepare<'a>(
    t: &Tools,
    cfg: &'a Config,
    pinned: &'a [Pinned],
    name: &str,
) -> Result<(&'a Design, String, PathBuf, PathBuf)> {
    let listed = pinned
        .iter()
        .find(|p| p.name == name)
        .with_context(|| format!("{PINNED}: no design `{name}`"))?;
    let design = cfg
        .design
        .get(name)
        .with_context(|| format!("{CONFIG}: no design `{name}`"))?;
    let sdc_rel = listed.sdc.clone();
    let sdc = t.root.join(&sdc_rel);
    if !sdc.is_file() {
        bail!("{} does not exist", sdc.display());
    }
    let dir = t.root.join("out/designs").join(name);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    Ok((design, sdc_rel, sdc, dir))
}

/// Synthesises `name` twice, requires identical netlists, writes `netlist.v` into `dir`,
/// prints the counts and returns the netlist text.
fn synthesise_twice(t: &Tools, cfg: &Config, name: &str, dir: &Path) -> Result<String> {
    let mut netlists = Vec::new();
    let mut stat = None;
    for run in 0..2 {
        let rdir = dir.join(format!("run{run}"));
        std::fs::create_dir(&rdir)?;
        let out = rdir.join("netlist.v");
        stat = Some(synthesise(
            &t.root, &t.yosys, cfg, name, &t.hd, &rdir, &out,
        )?);
        netlists.push(std::fs::read(&out)?);
        std::fs::remove_dir_all(&rdir)?;
    }
    if netlists[0] != netlists[1] {
        bail!("{name}: two runs of the reference script wrote different netlists");
    }
    let (_, area) = stat.context("no run")?;
    std::fs::write(dir.join("netlist.v"), &netlists[0])?;
    let text = String::from_utf8_lossy(&netlists[0]).into_owned();
    let c = count_cells(&text);
    println!(
        "{name}: netlist out/designs/{name}/netlist.v, 2 runs byte-identical\n  \
         {} cells ({} flip-flops, {} latches, {} clock gates), area {area} um^2",
        c.total, c.flops, c.latches, c.clock_gates
    );
    Ok(text)
}

/// Sequential equivalence of the golden form of the RTL against the netlist of `dir`, printed.
/// A proof gets the negative control.
fn equivalence(
    t: &Tools,
    cfg: &Config,
    name: &str,
    text: &str,
    dir: &Path,
    limit: u64,
) -> Result<()> {
    let design = &cfg.design[name];
    let netlist = dir.join("netlist.v");
    let golden = dir.join("golden.v");
    run_script(&t.root, &t.yosys, cfg, name, GOLDEN, &t.hd, dir, &golden)?;
    let kdir = dir.join("kepler");
    std::fs::create_dir(&kdir)?;
    let what = "kepler-formal sec (column, decides nothing), golden RTL against netlist";
    let log = format!("log: out/designs/{name}/kepler/kepler.log");
    match sec(t, design, &kdir, &golden, &netlist, limit)? {
        Sec::Proved(l) => {
            let bad = kdir.join("perturbed.v");
            std::fs::write(&bad, perturb(text)?)?;
            let control = sec(t, design, &kdir, &golden, &bad, limit)?;
            println!(
                "  {what}: {l}\n  negative control (one xor2_1 swapped for or2_1): {control:?}"
            );
            if control != Sec::Difference {
                bail!("{name}: the negative control was not found: {control:?}");
            }
        }
        Sec::Partial(l) => println!("  {what}: {l}\n  {log}"),
        Sec::Difference => bail!(
            "{name}: kepler-formal found a difference (see {})",
            kdir.display()
        ),
        Sec::TimedOut(s) => println!("  {what}: no verdict within {s} s ({log})"),
        Sec::Other(l) => println!("  {what}: no verdict, last line `{l}` ({log})"),
    }
    Ok(())
}

/// Times the netlist of `dir` with `OpenSTA` and `siliconcraft` for the SDC `sdc` (`sdc_rel` in the report).
fn timing(t: &Tools, design: &Design, name: &str, sdc: (&str, &Path), dir: &Path) -> Result<()> {
    let (sdc_rel, sdc) = sdc;
    let netlist = dir.join("netlist.v");
    let lib = t.hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    println!("  timing, no wires (ns; TNS is the sum of the negative slacks):");
    println!("{HEADER}");
    let script = dir.join("sta.tcl");
    std::fs::write(&script, sta_script(&lib, &netlist, &design.top, sdc))?;
    let sta_text = run_sta(&t.sta, &script, &dir.join("sta.log"))?;
    let sta = parse_sta(&sta_text)
        .with_context(|| format!("no slack in the OpenSTA output:\n{sta_text}"))?;
    println!("  SDC: {sdc_rel}");
    println!("{}", row(name, "OpenSTA", &sta));
    let r = ours(&t.sc, &t.sclib, dir, &netlist, sdc, "correlate")?;
    println!("{}", row(name, "sc correlate", &r));
    print_notes(&r);
    Ok(())
}

/// Synthesises, checks and times the design `name`.
fn pinned(t: &Tools, cfg: &Config, listed: &[Pinned], name: &str, limit: u64) -> Result<()> {
    let (design, sdc_rel, sdc, dir) = prepare(t, cfg, listed, name)?;
    let text = synthesise_twice(t, cfg, name, &dir)?;
    // The sign-off decides; the other columns are printed in every case and the verdict of
    // the sign-off is the exit status.
    let verdict = signoff(t, cfg, listed, name, &text, &dir);
    equivalence(t, cfg, name, &text, &dir, limit)?;
    timing(t, design, name, (&sdc_rel, &sdc), &dir)?;
    verdict
}

/// The clocks that an SDC creates with `create_clock -name N -period P [get_ports X]`. `P` is a
/// number or a `$variable` set by `set variable number`.
pub fn sdc_clocks(sdc: &str) -> Result<Vec<Clock>> {
    let mut vars: Vec<(String, f64)> = Vec::new();
    let mut clocks = Vec::new();
    for l in sdc.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        let value = |x: &str| -> Option<f64> {
            match x.strip_prefix('$') {
                Some(v) => vars.iter().find(|(n, _)| n == v).map(|(_, f)| *f),
                None => x.parse().ok(),
            }
        };
        if w.first() == Some(&"set")
            && w.len() == 3
            && let Some(f) = value(w[2])
        {
            vars.push((w[1].to_owned(), f));
        } else if w.first() == Some(&"create_clock") {
            let after = |key: &str| w.iter().position(|x| *x == key).and_then(|i| w.get(i + 1));
            let name = after("-name").context("create_clock without -name")?;
            let period = after("-period")
                .and_then(|x| value(x))
                .with_context(|| format!("create_clock {name}: no numeric -period"))?;
            let port = after("get_ports]")
                .or_else(|| w.last())
                .map(|x| x.trim_matches(|c| c == ']' || c == '{' || c == '}'))
                .context("create_clock without a port")?;
            let port = w
                .iter()
                .position(|x| x.starts_with("[get_ports"))
                .and_then(|i| w.get(i + 1))
                .map_or(port, |x| {
                    x.trim_matches(|c| c == ']' || c == '{' || c == '}')
                });
            clocks.push(Clock {
                name: (*name).to_owned(),
                port: port.to_owned(),
                period_ns: period,
            });
        }
    }
    Ok(clocks)
}

/// Checks an entry of `bench/designs.toml` against the files it names: the clocks of the SDC,
/// the commit of the nix file, the top and the parameters of the synthesis entry, and the `abc`
/// delay target, which is the shortest clock period.
pub fn check_listed(root: &Path, d: &Pinned, cfg: &Config) -> Result<()> {
    let name = &d.name;
    let sdc = std::fs::read_to_string(root.join(&d.sdc))
        .with_context(|| format!("{name}: cannot read {}", d.sdc))?;
    if sdc_clocks(&sdc)? != d.clocks {
        bail!("{name}: the clocks of the SDC differ from {PINNED}");
    }
    let nix = std::fs::read_to_string(root.join(&d.source.nix))
        .with_context(|| format!("{name}: cannot read {}", d.source.nix))?;
    if nix_rev(&nix) != Some(d.source.commit.as_str()) {
        bail!(
            "{name}: the pin {} is not the commit of {}",
            d.source.commit,
            d.source.nix
        );
    }
    let s = cfg
        .design
        .get(name)
        .with_context(|| format!("{CONFIG}: no design `{name}`"))?;
    if s.top != d.top {
        bail!(
            "{name}: top `{}` in {CONFIG}, `{}` in {PINNED}",
            s.top,
            d.top
        );
    }
    if s.reset.is_empty() {
        bail!("{name}: no reset port for the sequential check");
    }
    if s.manifest.as_ref().map(|m| (&m.file, &m.id))
        != d.manifest.as_ref().map(|m| (&m.file, &m.id))
    {
        bail!("{name}: the manifest differs between {CONFIG} and {PINNED}");
    }
    if d.manifest.is_none() && s.parameters != d.parameters {
        bail!("{name}: the parameters differ between {CONFIG} and {PINNED}");
    }
    let Some(f) = &d.frontend else {
        bail!("{name}: no `frontend` entry in {PINNED}");
    };
    let text = std::fs::read_to_string(root.join(&f.file))
        .with_context(|| format!("{name}: cannot read {}", f.file))?;
    let m = crate::corpus::Manifest::parse(&text).with_context(|| f.file.clone())?;
    if !m.design.iter().any(|e| e.id == f.id) {
        bail!("{name}: {} has no design `{}`", f.file, f.id);
    }
    let shortest = d
        .clocks
        .iter()
        .map(|c| c.period_ns)
        .fold(f64::MAX, f64::min);
    let target = f64::from(u32::try_from(s.target_ps).context("abc delay target")?);
    if (target - shortest * 1000.0).abs() > 1e-6 {
        bail!(
            "{name}: the abc delay target is {} ps, the shortest period {shortest} ns",
            s.target_ps
        );
    }
    Ok(())
}

/// The sign-off of a synthesised design: rIC3 on the netlist, and on the netlist with its first
/// `xor2_1` swapped (the negative control), which must show a difference. A design that is not
/// fully proved is an error.
fn signoff(
    t: &Tools,
    cfg: &Config,
    listed: &[Pinned],
    name: &str,
    text: &str,
    dir: &Path,
) -> Result<()> {
    let sec_cfg = load_sec_config(&t.root)?;
    let st = SecTools {
        yosys: t.yosys.clone(),
        ric3: t.ric3.clone(),
        hd: t.hd.clone(),
    };
    let netlist = dir.join("netlist.v");
    println!("  sign-off, rIC3 sequential equivalence of the RTL and the netlist:");
    let ctx = SecCtx {
        root: &t.root,
        cfg,
        listed,
        sec: &sec_cfg,
        tools: &st,
    };
    let job = sec_job(&ctx, name, &netlist, &dir.join("sec"))?;
    let report = crate::sec::run(&job)?;
    report.print();
    if !report.row.passes() {
        return report.finish();
    }
    let bad = dir.join("perturbed.v");
    std::fs::write(&bad, perturb(text)?)?;
    let mut job = sec_job(&ctx, name, &bad, &dir.join("sec-control"))?;
    job.control = true;
    let control = crate::sec::run(&job)?;
    println!("  negative control (one xor2_1 swapped for or2_1):");
    control.print();
    negative_control_result(name, &control.row)
}

/// Runs the pinned designs `names`.
pub fn run(root: &Path, names: &[String], sec_limit: u64) -> Result<()> {
    let t = tools(root)?;
    let cfg: Config = toml::from_str(
        &std::fs::read_to_string(root.join(CONFIG))
            .with_context(|| format!("cannot read {CONFIG}"))?,
    )
    .with_context(|| format!("bad {CONFIG}"))?;
    let listed: PinnedFile = toml::from_str(
        &std::fs::read_to_string(root.join(PINNED))
            .with_context(|| format!("cannot read {PINNED}"))?,
    )
    .with_context(|| format!("bad {PINNED}"))?;
    println!("{}", yosys(&t.yosys, &["-V"])?.trim());
    let rev = |nix: &str| -> String {
        std::fs::read_to_string(root.join(nix))
            .ok()
            .and_then(|s| nix_rev(&s).map(str::to_owned))
            .unwrap_or_else(|| "unknown".to_owned())
    };
    println!(
        "tools: sc {} (release build), OpenSTA {} (nix/opensta.nix), kepler-formal {} \
         (nix/kepler-formal.nix), rIC3 {} (nix/ric3.nix)",
        repo_commit(root),
        rev("nix/opensta.nix"),
        rev("nix/kepler-formal.nix"),
        rev("nix/ric3.nix")
    );
    let mut done: BTreeSet<&str> = BTreeSet::new();
    for name in names {
        if !done.insert(name) {
            continue;
        }
        if let Some(d) = listed.design.iter().find(|d| d.name == *name) {
            check_listed(root, d, &cfg)?;
            if std::env::var_os(&d.source.env).is_none() {
                bail!(
                    "{} is not set (run inside `nix develop .#ref`)",
                    d.source.env
                );
            }
            println!(
                "{name}: {} at {} ({}), top {}, parameters {:?}, SDC {}",
                d.source.repository, d.source.commit, d.source.licence, d.top, d.parameters, d.sdc
            );
        }
        pinned(&t, &cfg, &listed.design, name, sec_limit)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sec_verdicts_are_told_apart() {
        assert_eq!(
            sec_verdict("[x] No binary-defined difference was found. SEC proved.\n"),
            Sec::Proved("No binary-defined difference was found. SEC proved.".to_owned())
        );
        assert_eq!(sec_verdict("[x] Difference was found\n"), Sec::Difference);
        assert_eq!(
            sec_verdict(
                "opaque internal cell x\n[t] SEC partially proved equivalence at k = 0: 169/428 outputs proved.\n"
            ),
            Sec::Partial(
                "SEC partially proved equivalence at k = 0: 169/428 outputs proved. \
                 (the tool has no model of a library cell, see its log)"
                    .to_owned()
            )
        );
        assert_eq!(
            sec_verdict("a\nfailed to parse\n\n"),
            Sec::Other("failed to parse".to_owned())
        );
    }

    #[test]
    fn flow_names_every_file() {
        let f = flow_text(
            Path::new("/l.sclib"),
            Path::new("/n.v"),
            Path::new("/c.sdc"),
            Path::new("/r"),
        );
        assert!(f.contains("sclib = [\"/l.sclib\"]"), "{f}");
        assert!(
            f.contains("files = [\"/n.v\"]") && f.contains("files = [\"/c.sdc\"]"),
            "{f}"
        );
        assert!(f.contains("out_dir = \"/r\""), "{f}");
        let _: toml::Value = toml::from_str(&f).unwrap();
    }

    fn listed() -> PinnedFile {
        toml::from_str(include_str!("../../bench/designs.toml")).unwrap()
    }

    fn workspace() -> PathBuf {
        crate::xtask_dir().join("..")
    }

    #[test]
    fn sdc_clocks_resolve_variables_and_ports() {
        let s = "set p 2.5\ncreate_clock -name a -period $p [get_ports a_i]\n\
                 create_clock -name b -period 4 [get_ports {b_i}]\n";
        assert_eq!(
            sdc_clocks(s).unwrap(),
            [
                Clock {
                    name: "a".into(),
                    port: "a_i".into(),
                    period_ns: 2.5
                },
                Clock {
                    name: "b".into(),
                    port: "b_i".into(),
                    period_ns: 4.0
                },
            ]
        );
        assert!(sdc_clocks("create_clock -name a -period $nope [get_ports x]\n").is_err());
    }

    #[test]
    fn the_listed_designs_match_their_sdc_sources_and_synthesis_inputs() {
        let cfg: Config =
            toml::from_str(&std::fs::read_to_string(workspace().join(CONFIG)).unwrap()).unwrap();
        let all = listed().design;
        assert_eq!(all.len(), 2);
        for d in &all {
            check_listed(&workspace(), d, &cfg).unwrap();
        }
    }

    #[test]
    fn a_wrong_period_or_target_is_found() {
        let cfg: Config =
            toml::from_str(&std::fs::read_to_string(workspace().join(CONFIG)).unwrap()).unwrap();
        let mut d = listed().design.remove(1);
        d.clocks[0].period_ns += 0.1;
        let e = check_listed(&workspace(), &d, &cfg)
            .unwrap_err()
            .to_string();
        assert!(e.contains("clocks of the SDC"), "{e}");
        let mut d = listed().design.remove(1);
        d.source.commit.push('0');
        let e = check_listed(&workspace(), &d, &cfg)
            .unwrap_err()
            .to_string();
        assert!(e.contains("pin"), "{e}");
        let mut cfg = cfg;
        cfg.design.get_mut("cdc-fifo-gray").unwrap().target_ps += 1;
        let d = listed().design.remove(1);
        let e = check_listed(&workspace(), &d, &cfg)
            .unwrap_err()
            .to_string();
        assert!(e.contains("shortest period"), "{e}");
    }
}
