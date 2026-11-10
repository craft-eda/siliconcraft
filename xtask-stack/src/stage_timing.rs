//! `bench stage-timing`: the same OpenSTA script on placed DEFs of both flows, one table per DEF
//! (`stage_timing.tcl`): setup WNS, TNS and violators, HPWL, the clock latency figures when the
//! clocks are propagated, and the worst paths split into cell delay, wire delay and buffers,
//! with the length of the nets they cross and their launch and capture clock latency. Our DEFs
//! come from the kept checkpoints of `bench flow-compare --keep-steps` (`--ours-dir`,
//! `--ours-steps`); the DEFs of ORFS are written by `bench flow-compare` (`judge/stage-*.def`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::pulp::kit::Kit;

/// The command line of `bench stage-timing`.
pub(crate) struct Options {
    pub defs: Vec<(String, PathBuf)>,
    pub sdc: PathBuf,
    pub kit: Kit,
    /// Propagated clocks, with the median latency folded into the I/O delays; else ideal clocks.
    pub propagated: bool,
    pub paths: u32,
    pub out: PathBuf,
    pub ours_dir: Option<PathBuf>,
    pub ours_steps: Vec<String>,
    pub threads: u32,
}

/// Writes the DEF of the checkpoint of `step` from the variant folder `dir` of our flow: the
/// flow file up to that step and one `io.write_def`, resumed from `run-<step>` with the knobs the
/// flow ran with.
fn dump_ours(sc: &Path, dir: &Path, step: &str, out: &Path, threads: u32) -> Result<PathBuf> {
    let flow = std::fs::read_to_string(dir.join("flow.toml"))?;
    let mut text = String::new();
    let mut found = false;
    for (i, block) in flow.split("[[step]]").enumerate() {
        if i == 0 {
            text.push_str(block);
            continue;
        }
        text.push_str("[[step]]");
        text.push_str(block);
        if block.contains(&format!("path = \"{step}\"\n")) {
            found = true;
            break;
        }
    }
    if !found {
        bail!("no step `{step}` in {}", dir.join("flow.toml").display());
    }
    let def = out.join(format!("ours-{step}.def"));
    let _ = writeln!(
        text,
        "\n[[step]]\npath = \"dump\"\ncommand = \"io.write_def\"\nparams = {{ out = \"{}\", def_version = \"5.8\", special_via_form = \"path\" }}",
        def.display()
    );
    let flow_file = out.join(format!("dump-{step}.toml"));
    std::fs::write(&flow_file, text)?;
    let sets = std::fs::read_to_string(dir.join("sets.txt"))?;
    let mut run = None;
    for e in std::fs::read_dir(dir)?.flatten() {
        let p = e.path().join(format!("run-{step}"));
        if p.is_dir() {
            run = Some(p);
        }
    }
    let run =
        run.with_context(|| format!("no kept checkpoint run-{step} under {}", dir.display()))?;
    let run_dir = out.join(format!("run-dump-{step}"));
    let _ = std::fs::remove_dir_all(&run_dir);
    let mut cmd = Command::new(sc);
    cmd.current_dir(dir)
        .arg("run")
        .arg(&flow_file)
        .args(["--color", "never", "--run-dir"])
        .arg(&run_dir)
        .args(["--from", "dump", "--to", "dump", "--input-run"])
        .arg(&run);
    for l in sets.lines() {
        cmd.arg(l);
    }
    cmd.args(["--set", &format!("run.threads={threads}")]);
    let st = cmd.status().context("cannot start sc")?;
    if !st.success() {
        bail!("sc run of the dump of `{step}` failed ({st})");
    }
    let _ = std::fs::remove_dir_all(&run_dir);
    Ok(def)
}

/// The script of one DEF.
fn script(files: &crate::cts_compare::OrFiles, def: &Path, o: &Options, work: &Path) -> String {
    let mut t = crate::cts_compare::or_read_io(files, def, &o.sdc, o.propagated);
    t.push_str("set sta_recovery_removal_checks_enabled 0\n");
    if o.propagated {
        t.push_str(crate::cts_compare::IO_PROPAGATE_TCL);
    } else {
        t.push_str("unset_propagated_clock [all_clocks]\n");
    }
    t.push_str("estimate_parasitics -placement\n");
    if o.propagated {
        t.push_str(crate::cts_compare::IO_LATENCY_TCL);
    }
    let _ = writeln!(
        t,
        "set st_unit_ps {}\nset st_propagated {}\nset st_dir {{{}}}\nset st_paths {}",
        files.time_unit_ns * 1000.0,
        i32::from(o.propagated),
        work.display(),
        o.paths
    );
    t.push_str(include_str!("stage_timing.tcl"));
    t
}

pub(crate) fn run(root: &Path, o: &Options) -> Result<()> {
    std::fs::create_dir_all(&o.out)?;
    let out = std::path::absolute(&o.out)?;
    let openroad = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
    let orfs = std::env::var_os("SC_ORFS")
        .map(PathBuf::from)
        .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
    let sc = crate::ref_designs::sc_binary(root)?;
    let kit = crate::pulp::kit::prepare(root, o.kit, &sc)?;
    let (platform, lefs) = crate::place_eval::platform_files(o.kit);
    let pdir = orfs.join("flow/platforms").join(platform);
    let files = crate::cts_compare::OrFiles {
        lefs: lefs.iter().map(|l| pdir.join(l)).collect(),
        libertys: kit.libertys.clone(),
        set_rc: pdir.join("setRC.tcl"),
        time_unit_ns: o.kit.time_unit_ns(),
    };
    let mut o = Options {
        sdc: std::path::absolute(&o.sdc)?,
        defs: o.defs.clone(),
        ours_dir: o.ours_dir.clone(),
        ours_steps: o.ours_steps.clone(),
        out: out.clone(),
        ..*o
    };
    let mut defs = std::mem::take(&mut o.defs);
    let o = &o;
    if let Some(dir) = &o.ours_dir {
        for step in &o.ours_steps {
            defs.push((
                format!("ours-{step}"),
                dump_ours(&sc, &std::path::absolute(dir)?, step, &out, o.threads)?,
            ));
        }
    }
    for (name, def) in defs {
        let work = out.join(&name);
        std::fs::create_dir_all(&work)?;
        let def = std::path::absolute(def)?;
        let (_, text) = crate::route_detailed::openroad(
            &openroad,
            &work,
            "stage-timing",
            &script(&files, &def, o, &work),
        )?;
        println!("== {name} ({})", def.display());
        for l in text.lines() {
            if l.starts_with("ST_")
                || l.starts_with("Clock ")
                || l.contains("skew")
                || l.contains("latency")
            {
                println!("{l}");
            }
        }
        std::fs::write(work.join("stage-timing.txt"), &text)?;
    }
    Ok(())
}
