//! `cargo xtask bench ref-synth --design NAME`: the pinned gate-level designs of the M1a gates.
//!
//! A design of `bench/designs.toml` (inputs in the entry of the same name in
//! `bench/reference/synth.toml`) is synthesised twice with the
//! reference script (the netlists must be byte-identical) into `out/designs/<name>/netlist.v`.
//! The golden form of the RTL is checked against the netlist with kepler-formal (`-v sec`,
//! within a time limit; a timeout is a result, not an error). `OpenSTA` times the netlist with the
//! SDC of `bench/designs/<name>/`, and the release `sc` binary times it in the `estimate` and the
//! `correlate` delay mode with `timing.report`, without wires. Nothing is tuned: the numbers are
//! printed side by side. Every tool runs as a separate process. Netlists and logs stay under
//! `out/`, which is not tracked.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use serde::Deserialize;

use crate::ref_synth::{
    CONFIG, Config, Design, GOLDEN, ManifestRef, perturb, run_script, sec_reset_args, synthesise,
    yosys,
};

/// The list of the pinned designs, relative to the workspace root.
const PINNED: &str = "bench/designs.toml";

/// A clock the SDC of a pinned design creates.
#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Clock {
    pub name: String,
    pub port: String,
    pub period_ns: f64,
}

/// The pin of the RTL of a pinned design.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourcePin {
    pub repository: String,
    pub commit: String,
    /// The nix file that fetches it; it holds the same commit.
    pub nix: String,
    pub env: String,
    pub licence: String,
}

/// One entry of `bench/designs.toml`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pinned {
    pub name: String,
    pub top: String,
    pub manifest: Option<ManifestRef>,
    /// The entry of the frontend corpus that runs the design through `rtl.read` and
    /// `synth.elaborate` (`cargo xtask frontend corpus`). Its sources, top and parameters are
    /// those of the reference synthesis; a test checks it.
    pub frontend: Option<ManifestRef>,
    pub source: SourcePin,
    pub parameters: Vec<String>,
    pub sdc: String,
    pub clocks: Vec<Clock>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PinnedFile {
    design: Vec<Pinned>,
}

/// The environment of the run.
struct Tools {
    root: PathBuf,
    yosys: PathBuf,
    kepler: PathBuf,
    ric3: PathBuf,
    sta: PathBuf,
    hd: PathBuf,
    /// The release `sc` and the library it loads, rebuilt in this run.
    sc: PathBuf,
    sclib: PathBuf,
}

/// Cell counts of a netlist: all cells, flip-flops, latches and clock gates.
#[derive(Debug, PartialEq, Eq)]
pub struct Cells {
    pub total: u64,
    pub flops: u64,
    pub latches: u64,
    pub clock_gates: u64,
}

/// The cells of a Yosys netlist: one instance per line that starts with a sky130 cell name.
pub fn count_cells(netlist: &str) -> Cells {
    let mut c = Cells {
        total: 0,
        flops: 0,
        latches: 0,
        clock_gates: 0,
    };
    for l in netlist.lines() {
        let Some(kind) = l.trim_start().strip_prefix("sky130_fd_sc_hd__") else {
            continue;
        };
        let kind = kind.split_whitespace().next().unwrap_or("");
        c.total += 1;
        if kind.starts_with("dlclkp") || kind.starts_with("sdlclkp") {
            c.clock_gates += 1;
        } else if kind.starts_with("dlx") {
            c.latches += 1;
        } else if kind.starts_with("df") || kind.starts_with("edf") || kind.starts_with("sdf") {
            c.flops += 1;
        }
    }
    c
}

/// Endpoint counts of one timer: all endpoints and those with a setup and with a hold slack.
#[derive(Debug, PartialEq, Eq)]
pub struct Counts {
    pub endpoints: u64,
    pub timed_setup: u64,
    pub timed_hold: u64,
}

/// The slacks of one timer in ns, its endpoint counts and its timing diagnostics.
#[derive(Debug, PartialEq)]
pub struct Timing {
    pub setup_worst: f64,
    pub setup_tns: f64,
    pub setup_violators: Option<u64>,
    pub hold_worst: f64,
    pub counts: Counts,
    /// The header lines of the `note[TIM...]` and `warning[TIM...]` diagnostics, once each.
    pub notes: Vec<String>,
}

fn number(line: &str, prefix: &str) -> Option<f64> {
    line.trim().strip_prefix(prefix)?.trim().parse().ok()
}

/// The endpoints of the `report_checks -format end` tables of `OpenSTA`: the number of different
/// endpoints in the setup tables and in the hold tables.
fn sta_timed(text: &str) -> (u64, u64) {
    let mut sets = [BTreeSet::new(), BTreeSet::new()];
    let mut which = None;
    for l in text.lines() {
        if l.starts_with("max_delay/setup") {
            which = Some(0);
        } else if l.starts_with("min_delay/hold") {
            which = Some(1);
        } else if let Some(i) = which
            && (l.trim_end().ends_with("(MET)") || l.trim_end().ends_with("(VIOLATED)"))
            && let Some(pin) = l.split_whitespace().next()
        {
            sets[i].insert(pin.to_owned());
        }
    }
    (sets[0].len() as u64, sets[1].len() as u64)
}

/// The numbers of the `OpenSTA` script: `worst slack max|min`, `tns max`, `ENDPOINTS n` and the
/// end tables.
pub fn parse_sta(text: &str) -> Option<Timing> {
    let find = |prefix: &str| text.lines().find_map(|l| number(l, prefix));
    let (timed_setup, timed_hold) = sta_timed(text);
    Some(Timing {
        setup_worst: find("worst slack max")?,
        setup_tns: find("tns max")?,
        setup_violators: None,
        hold_worst: find("worst slack min")?,
        counts: Counts {
            endpoints: text
                .lines()
                .find_map(|l| l.trim().strip_prefix("ENDPOINTS ")?.parse().ok())?,
            timed_setup,
            timed_hold,
        },
        notes: Vec::new(),
    })
}

/// The `Endpoints:` and `Timed:` lines of `summary.txt`.
fn summary_counts(text: &str) -> Option<Counts> {
    let after = |p: &str| text.lines().find_map(|l| l.trim().strip_prefix(p));
    let endpoints = after("Endpoints:")?.trim().parse().ok()?;
    let timed = after("Timed:")?;
    let part = |key: &str| -> Option<u64> {
        timed
            .split(',')
            .find_map(|x| x.trim().strip_prefix(key)?.trim().parse().ok())
    };
    Some(Counts {
        endpoints,
        timed_setup: part("setup")?,
        timed_hold: part("hold")?,
    })
}

/// The first line of each `note[TIM...]` and `warning[TIM...]` diagnostic of an `sc` run, once.
pub fn timing_notes(output: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in output.lines() {
        if (l.starts_with("note[TIM") || l.starts_with("warning[TIM")) && !v.iter().any(|x| x == l)
        {
            v.push(l.to_owned());
        }
    }
    v
}

/// The `(total)` rows of `summary.txt` of `timing.report` (ps) as ns.
pub fn parse_summary(text: &str) -> Option<Timing> {
    let mut rows: Vec<(f64, f64, u64)> = Vec::new();
    for l in text.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() == 5 && f[0] == "(total)" && f[1] == "all" {
            rows.push((f[2].parse().ok()?, f[3].parse().ok()?, f[4].parse().ok()?));
        }
    }
    let [setup, hold] = rows[..] else {
        return None;
    };
    Some(Timing {
        setup_worst: setup.0 / 1000.0,
        setup_tns: setup.1 / 1000.0,
        setup_violators: Some(setup.2),
        hold_worst: hold.0 / 1000.0,
        counts: summary_counts(text)?,
        notes: Vec::new(),
    })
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

/// The Tcl script of `OpenSTA`.
pub(crate) fn sta_script(lib: &Path, netlist: &Path, top: &str, sdc: &Path) -> String {
    format!(
        "read_liberty {lib}\nread_verilog {nl}\nlink_design {top}\nread_sdc {sdc}\n\
         report_worst_slack -max -digits 4\nreport_worst_slack -min -digits 4\n\
         report_wns -digits 4\nreport_tns -digits 4\n\
         puts \"ENDPOINTS [llength [sta::endpoints]]\"\n\
         report_checks -path_delay max -group_path_count 1000000 -unique_paths_to_endpoint \
         -format end -digits 3\n\
         report_checks -path_delay min -group_path_count 1000000 -unique_paths_to_endpoint \
         -format end -digits 3\n",
        lib = lib.display(),
        nl = netlist.display(),
        sdc = sdc.display(),
    )
}

/// The flow file of `sc`: library, netlist, constraints, report.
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

/// The cargo arguments of the release `sc`.
pub const SC_RELEASE_BUILD: &[&str] = &["build", "--release", "-p", "sc-cli", "--locked"];

/// The release `sc` binary, built now, in a target folder that this source tree owns
/// ([`claim_target`]).
///
/// # Errors
/// When the target folder builds another source tree, the build fails or the binary is missing.
pub fn sc_binary(root: &Path) -> Result<PathBuf> {
    let target = target_dir(root);
    claim_target(root, &target)?;
    crate::cmd::run("cargo", SC_RELEASE_BUILD)?;
    let bin = target.join("release").join("sc");
    if !bin.is_file() {
        bail!("{} was not built", bin.display());
    }
    Ok(bin)
}

/// The target folder of cargo for the workspace at `root`: `CARGO_TARGET_DIR` (relative to
/// `root`) or `root/target`.
pub fn target_dir(root: &Path) -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), |d| root.join(d))
}

/// The file in a target folder that names the source tree it builds.
pub const TARGET_OWNER: &str = "sc-source-tree";

/// Claims the target folder `target` for the source tree at `root`, or refuses it when it builds
/// another tree.
///
/// Cargo takes a workspace crate as up to date when its build record is newer than its source
/// files, and the record does not say which tree it came from (its paths are relative to the
/// workspace root). In a target folder that two worktrees share, the binary of one tree then
/// links the crates that the other tree built last whenever the files of the first are older: a
/// placed run of one branch got an `sc` with the `sc-synth` of another worktree, which refused a
/// knob value that the branch adds (`API0004`). The file [`TARGET_OWNER`] in the folder names
/// the canonical `root` of the tree that builds there. A folder inside `root` is that tree's
/// (a clone from the donor copies the times of the files, so cargo rebuilds what differs), and
/// its file is written again on every claim. A folder outside `root` is claimed when it names
/// `root` or holds no build yet; a folder that names another tree, or holds a build and names no
/// tree, is refused.
///
/// Only the commands that build `sc` or `tile-route` for a benchmark claim the folder; another
/// cargo command run by another tree in it (`cargo nextest`, `cargo xtask ci`) is not checked.
///
/// # Errors
/// When the folder builds another tree or a tree it does not name, or the folder or file cannot
/// be made or read.
pub fn claim_target(root: &Path, target: &Path) -> Result<()> {
    let root = root
        .canonicalize()
        .with_context(|| root.display().to_string())?;
    std::fs::create_dir_all(target).with_context(|| target.display().to_string())?;
    let target = target
        .canonicalize()
        .with_context(|| target.display().to_string())?;
    let file = target.join(TARGET_OWNER);
    let ours = root.display().to_string();
    if target.starts_with(&root) {
        return std::fs::write(&file, format!("{ours}\n"))
            .with_context(|| file.display().to_string());
    }
    let built = ["release", "debug", ".rustc_info.json"]
        .iter()
        .any(|p| target.join(p).exists());
    let first = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file);
    match first {
        Ok(mut f) if !built => {
            use std::io::Write as _;
            return f
                .write_all(format!("{ours}\n").as_bytes())
                .with_context(|| file.display().to_string());
        }
        Ok(_) => {
            std::fs::remove_file(&file).with_context(|| file.display().to_string())?;
            bail!(
                "the target folder {} holds a build and names no source tree: cargo takes a crate \
                 as up to date by the times of its files, so a build here could link crates of \
                 another tree into this `sc`; use an empty target folder for this tree \
                 (CARGO_TARGET_DIR)",
                target.display()
            );
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e).with_context(|| file.display().to_string()),
    }
    let text = std::fs::read_to_string(&file).with_context(|| file.display().to_string())?;
    let named = text.trim_end_matches('\n');
    if named != ours {
        bail!(
            "the target folder {} builds the source tree {named} ({}), not {ours}: cargo takes a \
             crate as up to date by the times of its files, so a build here would link crates \
             of the other tree into this `sc`; use an empty target folder for this tree \
             (CARGO_TARGET_DIR)",
            target.display(),
            file.display()
        );
    }
    Ok(())
}

/// Runs `sc` with `args` and returns its output, or an error with it when `sc` fails.
pub(crate) fn sc(bin: &Path, args: &[String]) -> Result<String> {
    let out = Command::new(bin)
        .args(args)
        .args(["--color", "never"])
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    if !out.status.success() {
        bail!(
            "sc {} failed ({}):\n{}{}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
}

/// The compiled sky130 library under `out/designs`, always rebuilt with `bin`, so it never
/// outlives a change of its inputs or of the build id of `sc`.
pub fn build_sclib(root: &Path, hd: &Path, bin: &Path) -> Result<PathBuf> {
    build_sclib_of(
        root,
        hd,
        bin,
        "sky130_fd_sc_hd__tt_025C_1v80.lib",
        "sky130_fd_sc_hd.sclib",
    )
}

/// [`build_sclib`] for the Liberty file `liberty` of the kit folder `hd`, written to `out_name`
/// in `out/designs/`. The corner libraries of a multi-corner run are built this way.
///
/// # Errors
/// `sc lib build` fails or `SC_ORFS` is not set.
pub fn build_sclib_of(
    root: &Path,
    hd: &Path,
    bin: &Path,
    liberty: &str,
    out_name: &str,
) -> Result<PathBuf> {
    let out = root.join("out/designs").join(out_name);
    std::fs::create_dir_all(root.join("out/designs"))?;
    if out.exists() {
        std::fs::remove_file(&out)?;
    }
    let (tech, cells) = sky130_lefs()?;
    let config = std::fs::read_to_string(root.join(CONFIG))
        .with_context(|| format!("cannot read {CONFIG}"))?;
    let mut args: Vec<String> = vec!["lib".into(), "build".into()];
    args.extend([
        "--liberty".into(),
        hd.join(liberty).display().to_string(),
        "--tech-lef".into(),
        tech.display().to_string(),
        "--cell-lefs".into(),
        cells.display().to_string(),
    ]);
    args.extend(via_rc_args(&config)?);
    args.extend(["--out".into(), out.display().to_string()]);
    sc(bin, &args)?;
    Ok(out)
}

/// The `--via-rc` argument of the sky130 library from the `via_rc` rows of its entry in the
/// reference config (none: no argument).
///
/// # Errors
/// The config does not parse or has no library `sky130_hd`.
pub fn via_rc_args(config_text: &str) -> Result<Vec<String>> {
    let cfg: Config = toml::from_str(config_text).with_context(|| format!("bad {CONFIG}"))?;
    let lib = cfg
        .library
        .get("sky130_hd")
        .with_context(|| format!("{CONFIG}: no library `sky130_hd`"))?;
    if lib.via_rc.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec!["--via-rc".into(), serde_json::to_string(&lib.via_rc)?])
}

/// The technology LEF and the merged cell LEF of the sky130hd platform of the pinned ORFS
/// (`SC_ORFS`), the same files the reference flow reads, from which every sky130 kit library
/// of the harness is built. The Liberty file stays the one of the PDK (`SC_SKY130_HD`).
///
/// # Errors
/// `SC_ORFS` is not set or a file is missing.
pub fn sky130_lefs() -> Result<(PathBuf, PathBuf)> {
    let orfs = std::env::var_os("SC_ORFS")
        .map(PathBuf::from)
        .context("SC_ORFS is not set (run inside `nix develop .#synth`)")?;
    let (platform, [tech, cells]) =
        crate::place_eval::platform_files(crate::pulp::kit::Kit::Sky130);
    let dir = orfs.join("flow/platforms").join(platform);
    let (tech, cells) = (dir.join(tech), dir.join(cells));
    for f in [&tech, &cells] {
        if !f.is_file() {
            bail!("{} does not exist (SC_ORFS)", f.display());
        }
    }
    Ok((tech, cells))
}

/// The timing of `sc` in one delay mode.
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

/// The commit text of the first `rev = "..."` of a nix file.
pub fn nix_rev(nix: &str) -> Option<&str> {
    let rest = nix.split("rev = \"").nth(1)?;
    rest.split('"').next()
}

/// The commit of the repository at `root`, `+dirty` when the tree has changes.
pub fn repo_commit(root: &Path) -> String {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    let head = git(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".to_owned());
    match git(&["status", "--porcelain"]) {
        Some(s) if !s.is_empty() => format!("{head}+dirty"),
        _ => head,
    }
}

/// The `OpenSTA` output lines that are warnings and not in `ALLOWED_STA_WARNINGS`.
pub fn unexpected_warnings(output: &str) -> Vec<String> {
    output
        .lines()
        .filter(|l| l.trim_start().starts_with("Warning"))
        .filter(|l| !ALLOWED_STA_WARNINGS.iter().any(|a| l.contains(a)))
        .map(str::to_owned)
        .collect()
}

/// Text of `OpenSTA` warnings that a run may print, each with the reason. None so far.
const ALLOWED_STA_WARNINGS: &[&str] = &[];

/// Runs `OpenSTA` on `script`; any warning outside `ALLOWED_STA_WARNINGS` is an error. The output
/// of both streams is kept in `log`.
pub(crate) fn run_sta(bin: &Path, script: &Path, log: &Path) -> Result<String> {
    let out = Command::new(bin)
        .args(["-no_init", "-no_splash", "-exit"])
        .arg(script)
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::write(log, &text)?;
    if !out.status.success() {
        bail!("OpenSTA exited with {}:\n{text}", out.status);
    }
    let bad = unexpected_warnings(&text);
    if !bad.is_empty() {
        bail!(
            "OpenSTA printed {} unexpected warnings (see {}):\n{}",
            bad.len(),
            log.display(),
            bad.iter().take(10).cloned().collect::<Vec<_>>().join("\n")
        );
    }
    Ok(text)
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

/// The `sc` diagnostics of a row, one indented line each.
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

/// Times the netlist of `dir` with `OpenSTA` and `sc` for the SDC `sdc` (`sdc_rel` in the report).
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
    for (who, mode) in [("sc correlate", "correlate"), ("sc estimate", "estimate")] {
        let r = ours(&t.sc, &t.sclib, dir, &netlist, sdc, mode)?;
        println!("{}", row(name, who, &r));
        print_notes(&r);
    }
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

/// The reset ports `port=level` of `name` (from `bench/reference/synth.toml`) and its clock
/// ports: from `bench/designs.toml` for a pinned design, from the `clocks` of its `synth.toml`
/// entry for another one. A design with neither has no clock list, and the check refuses it.
fn sec_ports(cfg: &Config, listed: &[Pinned], name: &str) -> Result<(Vec<String>, Vec<String>)> {
    let design = cfg
        .design
        .get(name)
        .with_context(|| format!("{CONFIG}: no design `{name}`"))?;
    let pinned: Option<Vec<String>> = listed
        .iter()
        .find(|p| p.name == name)
        .map(|p| p.clocks.iter().map(|c| c.port.clone()).collect());
    let clocks = match pinned {
        Some(_) if !design.clocks.is_empty() => {
            bail!("{name}: clocks are listed in {PINNED} and in {CONFIG}")
        }
        Some(c) => c,
        None => design.clocks.clone(),
    };
    Ok((design.reset.clone(), clocks))
}

/// The paths of the tools of the sign-off.
struct SecTools {
    yosys: PathBuf,
    ric3: PathBuf,
    hd: PathBuf,
}

/// What the sign-off jobs of one command line share.
struct SecCtx<'a> {
    root: &'a Path,
    cfg: &'a Config,
    listed: &'a [Pinned],
    sec: &'a crate::sec::Config,
    tools: &'a SecTools,
}

/// The sign-off job of the design `name` against `netlist`, in the folder `work`.
fn sec_job(c: &SecCtx, name: &str, netlist: &Path, work: &Path) -> Result<crate::sec::Job> {
    let design = c
        .cfg
        .design
        .get(name)
        .with_context(|| format!("{CONFIG}: no design `{name}`"))?;
    let lib = c
        .cfg
        .library
        .get(&design.library)
        .with_context(|| format!("{CONFIG}: no library `{}`", design.library))?;
    let liberty = c.tools.hd.join(&lib.liberty);
    if !liberty.is_file() {
        bail!("{} does not exist", liberty.display());
    }
    let (resets, clocks) = sec_ports(c.cfg, c.listed, name)?;
    let scratch = work.join("rtl");
    std::fs::create_dir_all(&scratch)?;
    let crate::ref_synth::Inputs {
        sources, options, ..
    } = crate::ref_synth::inputs(c.root, design, &crate::ref_synth::env_dir, &scratch)?;
    let files: Vec<String> = sources.iter().map(|p| p.display().to_string()).collect();
    let gold_read = format!(
        "read_slang {} --top {} {}",
        files.join(" "),
        design.top,
        options.join(" ")
    );
    Ok(crate::sec::Job {
        name: name.to_owned(),
        top: design.top.clone(),
        gold_read,
        netlist: netlist.to_path_buf(),
        liberty,
        models: c.root.join("bench/reference/models"),
        resets,
        multiclock: clocks.len() > 1,
        clocks,
        work: work.join("run"),
        yosys: c.tools.yosys.clone(),
        ric3: c.tools.ric3.clone(),
        config: c.sec.clone(),
        control: false,
        keep_assertions: true,
    })
}

fn load_sec_config(root: &Path) -> Result<crate::sec::Config> {
    let text = std::fs::read_to_string(root.join(CONFIG))
        .with_context(|| format!("cannot read {CONFIG}"))?;
    crate::sec::load_config(&text)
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

/// The sign-off of the netlist `netlist` of the pinned design `name`, run in the folder `work`:
/// rIC3 on the RTL of the design against the netlist.
///
/// # Errors
/// A missing tool or input, or a check that cannot start.
pub(crate) fn signoff_report(
    root: &Path,
    name: &str,
    netlist: &Path,
    work: &Path,
) -> Result<crate::sec::Report> {
    let hd = std::env::var_os("SC_SKY130_HD")
        .map(PathBuf::from)
        .context("SC_SKY130_HD is not set")?;
    let st = SecTools {
        yosys: crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?,
        ric3: crate::reference::binary("rIC3", "SC_RIC3", "bin/ric3")?,
        hd,
    };
    let cfg: Config = toml::from_str(
        &std::fs::read_to_string(root.join(CONFIG))
            .with_context(|| format!("cannot read {CONFIG}"))?,
    )
    .with_context(|| format!("bad {CONFIG}"))?;
    let listed = pinned_designs(root)?;
    let sec_cfg = load_sec_config(root)?;
    let ctx = SecCtx {
        root,
        cfg: &cfg,
        listed: &listed,
        sec: &sec_cfg,
        tools: &st,
    };
    let job = sec_job(&ctx, name, netlist, work)?;
    crate::sec::run(&job)
}

/// `cargo xtask bench sec --design NAME`.
pub fn sec_command(
    root: &Path,
    name: &str,
    netlist: Option<&Path>,
    timeout: Option<u64>,
    negative_control: bool,
) -> Result<()> {
    let hd = std::env::var_os("SC_SKY130_HD")
        .map(PathBuf::from)
        .context("SC_SKY130_HD is not set (run inside `nix develop .#ref`)")?;
    let st = SecTools {
        yosys: crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?,
        ric3: crate::reference::binary("rIC3", "SC_RIC3", "bin/ric3")?,
        hd,
    };
    let cfg: Config = toml::from_str(
        &std::fs::read_to_string(root.join(CONFIG))
            .with_context(|| format!("cannot read {CONFIG}"))?,
    )
    .with_context(|| format!("bad {CONFIG}"))?;
    let listed = pinned_designs(root)?;
    let mut sec_cfg = load_sec_config(root)?;
    if let Some(s) = timeout {
        sec_cfg.timeout_s = s;
    }
    let dir = root.join("out/designs").join(name);
    let given = netlist.map_or_else(|| dir.join("netlist.v"), Path::to_path_buf);
    if !given.is_file() {
        bail!(
            "{} does not exist (run `cargo xtask bench ref-synth --design {name}` first)",
            given.display()
        );
    }
    let netlist = if negative_control {
        let bad = dir.join("perturbed.v");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&bad, perturb(&std::fs::read_to_string(&given)?)?)?;
        bad
    } else {
        given
    };
    println!("{}", yosys(&st.yosys, &["-V"])?.trim());
    println!("rIC3 {}", ric3_version(&st.ric3));
    let ctx = SecCtx {
        root,
        cfg: &cfg,
        listed: &listed,
        sec: &sec_cfg,
        tools: &st,
    };
    let mut job = sec_job(&ctx, name, &netlist, &dir.join("sec"))?;
    job.control = negative_control;
    println!("{name}: netlist {}", netlist.display());
    let report = crate::sec::run(&job)?;
    report.print();
    if negative_control {
        // The perturbed netlist must not be proved: a difference is the answer.
        negative_control_result(name, &report.row)
    } else {
        report.finish()
    }
}

/// The exit status of a negative control: zero only when the check found a difference.
fn negative_control_result(name: &str, row: &crate::sec::SecRow) -> Result<()> {
    if row.differs + row.differs_unreset >= 1 {
        Ok(())
    } else {
        bail!("{name}: the negative control was not found: {}", row.line())
    }
}

fn ric3_version(bin: &Path) -> String {
    Command::new(bin).arg("--version").output().map_or_else(
        |_| "(unknown version)".to_owned(),
        |o| String::from_utf8_lossy(&o.stdout).trim().to_owned(),
    )
}

/// `cargo xtask bench sec --model-check`.
pub fn model_check(root: &Path) -> Result<()> {
    let var = |v: &str| {
        std::env::var_os(v)
            .map(PathBuf::from)
            .with_context(|| format!("{v} is not set (run inside `nix develop .#ref`)"))
    };
    let cfg: Config = toml::from_str(
        &std::fs::read_to_string(root.join(CONFIG))
            .with_context(|| format!("cannot read {CONFIG}"))?,
    )
    .with_context(|| format!("bad {CONFIG}"))?;
    let lib = cfg
        .library
        .get("sky130_hd")
        .with_context(|| format!("{CONFIG}: no library `sky130_hd`"))?;
    let env = crate::sec::ModelCheckEnv {
        yosys: crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?,
        ric3: crate::reference::binary("rIC3", "SC_RIC3", "bin/ric3")?,
        iverilog: var("SC_IVERILOG")?,
        pdk: var("SC_SKY130_MODELS")?,
        models: root.join("bench/reference/models"),
        liberty: var("SC_SKY130_HD")?.join(&lib.liberty),
        work: root.join("out/sec-model-check"),
        timeout: std::time::Duration::from_mins(30),
    };
    crate::sec::model_check(&env)
}

/// The designs of `bench/designs.toml`.
///
/// # Errors
/// A file that cannot be read or parsed.
pub fn pinned_designs(root: &Path) -> Result<Vec<Pinned>> {
    let listed: PinnedFile = toml::from_str(
        &std::fs::read_to_string(root.join(PINNED))
            .with_context(|| format!("cannot read {PINNED}"))?,
    )
    .with_context(|| format!("bad {PINNED}"))?;
    Ok(listed.design)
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
    /// A target folder outside the tree is claimed by the first tree that builds in it and
    /// refused to every other; a folder inside a tree names that tree, so another tree that
    /// points at it is refused too; a folder that holds a build and names no tree is refused.
    /// Mutations: accepting a file that names another tree fails the first refusal; not writing
    /// the file inside the tree fails the second; claiming a folder with a build fails the third.
    #[test]
    fn a_target_folder_builds_one_tree_only() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        let name = |p: &std::path::Path| p.canonicalize().unwrap().display().to_string();
        let shared = dir.path().join("shared");
        super::claim_target(&one, &shared).unwrap();
        super::claim_target(&one, &shared).unwrap();
        let named = std::fs::read_to_string(shared.join(super::TARGET_OWNER)).unwrap();
        assert_eq!(named.trim_end(), name(&one));
        let refused = super::claim_target(&two, &shared).unwrap_err().to_string();
        assert!(refused.contains("builds the source tree"), "{refused}");
        assert!(refused.contains(&name(&one)), "{refused}");

        let inside = two.join("target");
        super::claim_target(&two, &inside).unwrap();
        let named = std::fs::read_to_string(inside.join(super::TARGET_OWNER)).unwrap();
        assert_eq!(named.trim_end(), name(&two));
        let refused = super::claim_target(&one, &inside).unwrap_err().to_string();
        assert!(refused.contains(&name(&two)), "{refused}");

        let used = dir.path().join("used");
        std::fs::create_dir_all(used.join("release")).unwrap();
        let refused = super::claim_target(&one, &used).unwrap_err().to_string();
        assert!(refused.contains("names no source tree"), "{refused}");
        assert!(!used.join(super::TARGET_OWNER).exists());
    }

    /// The via rows of the repository are the `set_layer_rc -via` lines of the platform
    /// `setRC.tcl` they copy (a mutation of a digit in `synth.toml` fails).
    #[test]
    fn the_sky130_via_resistance_is_the_platform_one() {
        let text = std::fs::read_to_string(crate::workspace_root().join(CONFIG)).unwrap();
        let args = super::via_rc_args(&text).unwrap();
        assert_eq!(args.len(), 2, "{args:?}");
        assert_eq!(args[0], "--via-rc");
        let rows: serde_json::Value = serde_json::from_str(&args[1]).unwrap();
        let set_rc = "set_layer_rc -via mcon -resistance 9.249146E-3\n\
            set_layer_rc -via via -resistance 4.5E-3\n\
            set_layer_rc -via via2 -resistance 3.368786E-3\n\
            set_layer_rc -via via3 -resistance 0.376635E-3\n\
            set_layer_rc -via via4 -resistance 0.00580E-3\n";
        let want: Vec<(String, f64)> = set_rc
            .lines()
            .map(|l| {
                let w: Vec<&str> = l.split_whitespace().collect();
                (w[2].to_owned(), w[4].parse().unwrap())
            })
            .collect();
        let got: Vec<(String, f64)> = rows
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["layer"].as_str().unwrap().to_owned(),
                    r["resistance_kohm"].as_f64().unwrap(),
                )
            })
            .collect();
        assert_eq!(got, want);
    }

    use super::*;

    #[test]
    fn cells_are_counted_by_kind() {
        let n = "module m();\n  sky130_fd_sc_hd__dfrtp_1 _1_ (.D(a));\n  \
                 sky130_fd_sc_hd__edfxtp_1 _2_ ();\n  sky130_fd_sc_hd__dlxtn_1 _3_ ();\n  \
                 sky130_fd_sc_hd__dlclkp_1 _4_ ();\n  sky130_fd_sc_hd__nand2_1 _5_ ();\n  \
                 sky130_fd_sc_hd__sdlclkp_2 _6_ ();\n  sky130_fd_sc_hd__sdfxtp_1 _7_ ();\n\
                 endmodule\n";
        assert_eq!(
            count_cells(n),
            Cells {
                total: 7,
                flops: 3,
                latches: 1,
                clock_gates: 2
            }
        );
    }

    #[test]
    fn opensta_numbers_are_read() {
        let t = "worst slack max -0.1509\nworst slack min 0.3312\nwns max -0.1509\n\
                 tns max -7.4192\nENDPOINTS 222\n\
                 max_delay/setup group clk\nEndpoint Required Actual Slack\n----\n\
                 a/D (c)  2.8  2.3  0.5 (MET)\nb/D (c)  2.8  2.9  -0.1 (VIOLATED)\n\
                 a/D (c)  2.8  2.3  0.5 (MET)\n\
                 min_delay/hold group clk\na/D (c)  0.1  0.5  0.4 (MET)\n";
        assert_eq!(
            parse_sta(t),
            Some(Timing {
                setup_worst: -0.1509,
                setup_tns: -7.4192,
                setup_violators: None,
                hold_worst: 0.3312,
                counts: Counts {
                    endpoints: 222,
                    timed_setup: 2,
                    timed_hold: 1
                },
                notes: Vec::new()
            })
        );
        assert_eq!(parse_sta("worst slack max 1\n"), None);
    }

    #[test]
    fn summary_total_rows_are_read_in_ns() {
        let s = "Setup\nGroup Class WNS TNS V\nclk all 1.0 2.0 3\n\
                 (total)  all     -268.7654  -22307.5268          83\n\nHold\n\
                 (total)  all      388.5741      0.0000           0\n\
                 Endpoints: 2653\nTimed: setup 2482, hold 2480\nNot timed: setup 171, hold 173\n";
        let t = parse_summary(s).unwrap();
        assert!((t.setup_worst + 0.268_765_4).abs() < 1e-12, "{t:?}");
        assert!((t.setup_tns + 22.307_526_8).abs() < 1e-12, "{t:?}");
        assert_eq!(t.setup_violators, Some(83));
        assert_eq!(
            t.counts,
            Counts {
                endpoints: 2653,
                timed_setup: 2482,
                timed_hold: 2480
            }
        );
        assert!((t.hold_worst - 0.388_574_1).abs() < 1e-12, "{t:?}");
        assert_eq!(parse_summary("(total)  all  1 2 3\n"), None);
        // Without the counts the summary is rejected, not defaulted.
        assert_eq!(
            parse_summary("(total)  all  1 2 3\n(total)  all  1 2 3\n"),
            None
        );
    }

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
    fn resets_and_clocks_come_from_existing_files() {
        let root = workspace();
        let read = |rel: &str| std::fs::read_to_string(root.join(rel)).unwrap();
        let cfg: Config = toml::from_str(&read(CONFIG)).unwrap();
        let listed = pinned_designs(&root).unwrap();
        let ports = |name: &str| sec_ports(&cfg, &listed, name).unwrap();
        // The resets are the `reset` lists of synth.toml, the clocks the ports of designs.toml.
        assert_eq!(
            ports("ibex-small"),
            (vec!["rst_ni=0".to_owned()], vec!["clk_i".to_owned()])
        );
        assert_eq!(
            ports("cdc-fifo-gray"),
            (
                vec!["src_rst_ni=0".to_owned(), "dst_rst_ni=0".to_owned()],
                vec!["src_clk_i".to_owned(), "dst_clk_i".to_owned()]
            )
        );
        // A design that is not pinned takes its clocks from its entry of synth.toml; one with
        // none has no clock list (the check refuses it).
        assert_eq!(
            ports("mac4"),
            (vec!["rst_n=0".to_owned()], vec!["clk".to_owned()])
        );
        let mut both = toml::from_str::<Config>(&read(CONFIG)).unwrap();
        both.design.get_mut("ibex-small").unwrap().clocks = vec!["x".to_owned()];
        let err = sec_ports(&both, &listed, "ibex-small")
            .unwrap_err()
            .to_string();
        assert!(err.contains("listed in"), "{err}");
        let err = sec_ports(&cfg, &listed, "nope").unwrap_err().to_string();
        assert!(err.contains(CONFIG) && err.contains("nope"), "{err}");
        // The checker options are the only addition to synth.toml, and they parse.
        let opts = crate::sec::load_config(&read(CONFIG)).unwrap();
        assert!(opts.timeout_s >= opts.per_output_s && opts.jobs >= 1);
    }

    #[test]
    fn a_negative_control_passes_only_when_a_difference_is_found() {
        use crate::sec::Outcome::{Differs, DiffersUnreset, Proved, TimedOut, Undecided, Vacuous};
        use crate::sec::SecRow;
        let row = |results: &[crate::sec::Outcome]| SecRow::tally("d", results, false);
        assert!(negative_control_result("d", &row(&[Proved, Differs])).is_ok());
        assert!(negative_control_result("d", &row(&[Proved, DiffersUnreset])).is_ok());
        for none in [
            row(&[Proved, Proved]),
            row(&[Proved, TimedOut]),
            row(&[Proved, Vacuous]),
            row(&[Proved, Undecided("x".to_owned())]),
        ] {
            let e = negative_control_result("d", &none).unwrap_err().to_string();
            assert!(e.contains("negative control was not found"), "{e}");
        }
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

    #[test]
    fn opensta_warnings_are_found_on_either_stream() {
        let t = "worst slack max 1\nWarning: 1 unannotated\n  Warning: indented\nnot a Warning\n";
        assert_eq!(unexpected_warnings(t).len(), 2);
        assert_eq!(
            unexpected_warnings("worst slack max 1\n"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn nix_revisions_are_read() {
        assert_eq!(nix_rev("a { rev = \"abc\"; }"), Some("abc"));
        assert_eq!(nix_rev("none"), None);
    }

    #[test]
    fn sc_notes_are_kept_once() {
        let o = "step x\nnote[TIM0501]: 5 endpoints\nsrc\nwarning[TIM0502]: latch\nnote[TIM0501]: 5 endpoints\nerror[X]: no\n";
        assert_eq!(
            timing_notes(o),
            ["note[TIM0501]: 5 endpoints", "warning[TIM0502]: latch"]
        );
    }

    #[test]
    fn script_reads_the_sdc_after_linking() {
        let s = sta_script(
            Path::new("/l.lib"),
            Path::new("/n.v"),
            "top",
            Path::new("/c.sdc"),
        );
        let link = s.find("link_design top").unwrap();
        assert!(link < s.find("read_sdc /c.sdc").unwrap());
    }
}
