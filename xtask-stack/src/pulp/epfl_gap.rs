//! `bench corpus synth --corpus epfl --abc-scripts`: a research table that says where the LUT-6
//! gap of an EPFL circuit comes from.
//!
//! Per circuit it takes the AIG that the stage `logic_opt` reads (the checkpoint of the step
//! `sweep`) and the AIG it writes (`opt`), and runs published ABC scripts on the first through
//! the pinned `abc` worker (the command line of `logic_opt::abc::AbcExchange`, `-q "read_aiger
//! in.aig; <script>; write_aiger out.aig"`, run as a process in a scratch folder, never
//! linked). Three kinds of rows:
//!
//! - `trace`: every command of the current script and of the SAT sweeping script of
//!   The stage `logic_opt` (`abc::RECIPE_A`, `abc::sat_sweep`), the AIG after each one written to
//!   its own file, so a command that does nothing shows as an equal row;
//! - `aig`: a script that ends in an AIG; the AIG is covered by our LUT-6 cover
//!   (`map::lut::lut_cover`, size mode), the same cover as the `lut6` output of the row;
//! - `abc`: a script that ends in a LUT mapping of ABC; its count is the `nd` of `print_stats`.
//!
//! Every row has the ANDs and levels of the AIG (or the LUTs and levels of ABC's mapping), and
//! the seconds ABC took. Every ABC run has a time limit; our own process only is killed.
//! Output order is the order of the circuits and scripts, whatever the thread count.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use sc_bit::aiger::{aig_to_module, export_job, module_job};
use sc_bit::{BIT, BitIr};
use sc_synth::logic_opt::abc::{RECIPE_A, sat_sweep};
use sc_synth::map::lut::{LutMode, LutOpts, lut_check, lut_cover};

/// The seconds an ABC run may take before it is killed.
const LIMIT_S: u64 = 300;

/// The limit of a script that collapses the circuit to BDDs, which most circuits of the suite
/// cannot do.
const COLLAPSE_LIMIT_S: u64 = 60;

/// The `resyn2` script of `abc.rc` of the ABC repository (`alias resyn2`).
const RESYN2: &str = "balance; rewrite; refactor; balance; rewrite; rewrite -z; balance; \
                      refactor -z; rewrite -z; balance";

/// The `compress2rs` script of `abc.rc` of the ABC repository (`alias compress2rs`).
const COMPRESS2RS: &str = "balance -l; resub -K 6 -l; rewrite -l; resub -K 6 -N 2 -l; \
                           refactor -l; resub -K 8 -l; balance -l; resub -K 8 -N 2 -l; \
                           rewrite -l; resub -K 10 -l; rewrite -z -l; resub -K 10 -N 2 -l; \
                           balance -l; resub -K 12 -l; refactor -z -l; resub -K 12 -N 2 -l; \
                           rewrite -z -l; balance -l";

/// How a row's result is read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The script ends in an AIG, covered by our cover.
    Aig,
    /// The script ends in a mapping of ABC, read from `print_stats`.
    Abc,
}

/// The scripts of the table: name, kind, commands (after `read_aiger`, before `write_aiger`
/// for an AIG).
#[allow(clippy::too_many_lines, reason = "one table of published scripts")]
fn scripts(conflicts: u64) -> Vec<(&'static str, Kind, String)> {
    let sweep = sat_sweep(conflicts);
    let s2 = format!("{RECIPE_A}; {sweep}");
    let ifk = "if -K 6";
    vec![
        ("strash", Kind::Aig, "strash".to_owned()),
        ("resyn2", Kind::Aig, format!("strash; {RESYN2}")),
        ("compress2rs", Kind::Aig, format!("strash; {COMPRESS2RS}")),
        ("recipe_a", Kind::Aig, RECIPE_A.to_owned()),
        ("recipe_a+sweep (logic_opt)", Kind::Aig, s2.clone()),
        (
            "dc2 x3",
            Kind::Aig,
            "strash; &get -n; &dc2; &dc2; &dc2; &put".to_owned(),
        ),
        (
            "synch2",
            Kind::Aig,
            "strash; &get -n; &synch2; &put; strash".to_owned(),
        ),
        (
            "compress2rs x3",
            Kind::Aig,
            format!("strash; {COMPRESS2RS}; {COMPRESS2RS}; {COMPRESS2RS}"),
        ),
        (
            "resub K16 N3",
            Kind::Aig,
            "strash; resub -K 16 -N 3; balance; resub -K 16 -N 3; resub -K 12 -N 3".to_owned(),
        ),
        (
            "deepsyn 20s",
            Kind::Aig,
            "strash; &get -n; &deepsyn -T 20 -S 1; &put".to_owned(),
        ),
        (
            "sopb",
            Kind::Aig,
            "strash; &get -n; &sopb; &put; strash".to_owned(),
        ),
        (
            "dsdb",
            Kind::Aig,
            "strash; &get -n; &dsdb; &put; strash".to_owned(),
        ),
        (
            "syn2",
            Kind::Aig,
            "strash; &get -n; &syn2; &put; strash".to_owned(),
        ),
        (
            "syn4",
            Kind::Aig,
            "strash; &get -n; &syn4; &put; strash".to_owned(),
        ),
        (
            "deepsyn 60s",
            Kind::Aig,
            "strash; &get -n; &deepsyn -T 60 -S 2; &put".to_owned(),
        ),
        (
            "if K8; sop; fx; if",
            Kind::Abc,
            format!("strash; if -K 8; sop; fx; strash; {ifk}"),
        ),
        (
            "if; mfs2 big window",
            Kind::Abc,
            format!("strash; {ifk}; mfs2 -a -W 20 -F 20 -L 1000 -M 10000"),
        ),
        (
            "sopb; if",
            Kind::Abc,
            format!("strash; &get -n; &sopb; &put; strash; {ifk}"),
        ),
        (
            "collapse; bidec",
            Kind::Aig,
            "strash; collapse; bidec; strash".to_owned(),
        ),
        (
            "collapse; dsd",
            Kind::Aig,
            "strash; collapse; dsd -g; strash".to_owned(),
        ),
        (
            "collapse; bidec; if",
            Kind::Abc,
            format!("strash; collapse; bidec; strash; {ifk}"),
        ),
        (
            "deepsyn 60s; if; mfs2",
            Kind::Abc,
            format!("strash; &get -n; &deepsyn -T 60 -S 2; &put; dch -f; {ifk}; mfs2 -a"),
        ),
        ("if -K 6", Kind::Abc, format!("strash; {ifk}")),
        ("recipe_a+sweep; if", Kind::Abc, format!("{s2}; {ifk}")),
        ("resyn2; if", Kind::Abc, format!("strash; {RESYN2}; {ifk}")),
        ("dch; if", Kind::Abc, format!("strash; dch -f; {ifk}")),
        (
            "resyn2; dch; if",
            Kind::Abc,
            format!("strash; {RESYN2}; dch -f; {ifk}"),
        ),
        ("if; mfs2", Kind::Abc, format!("strash; {ifk}; mfs2 -a")),
        ("if; lutpack", Kind::Abc, format!("strash; {ifk}; lutpack")),
        (
            "dch; if; mfs2; lutpack",
            Kind::Abc,
            format!("strash; dch -f; {ifk}; mfs2 -a; lutpack"),
        ),
        (
            "compress2rs; dch; if; mfs2",
            Kind::Abc,
            format!("strash; {COMPRESS2RS}; dch -f; {ifk}; mfs2 -a"),
        ),
        (
            "if+mfs2 x4",
            Kind::Abc,
            format!(
                "strash; {ifk}; mfs2 -a; strash; dch -f; {ifk}; mfs2 -a; strash; dch -f; {ifk}; \
                 mfs2 -a; strash; dch -f; {ifk}; mfs2 -a"
            ),
        ),
        (
            "synch2; &if; &mfs",
            Kind::Abc,
            "strash; &get -n; &synch2; &if -K 6; &mfs; &put".to_owned(),
        ),
        (
            "synch2; &lf",
            Kind::Abc,
            "strash; &get -n; &synch2; &lf -K 6; &put".to_owned(),
        ),
        (
            "deepsyn; dch; if; mfs2",
            Kind::Abc,
            format!("strash; &get -n; &deepsyn -T 20 -S 1; &put; dch -f; {ifk}; mfs2 -a"),
        ),
        (
            "collapse; sop; fx; if",
            Kind::Abc,
            format!("strash; collapse; sop; fx; strash; {ifk}"),
        ),
    ]
}

/// The pinned `abc` worker of the manifest in `SC_WORKERS`.
fn abc_path() -> Result<PathBuf> {
    let manifest = std::env::var_os("SC_WORKERS")
        .context("SC_WORKERS is not set; run inside `nix develop .#synth`")?;
    let text = std::fs::read_to_string(&manifest)
        .with_context(|| format!("reading {}", Path::new(&manifest).display()))?;
    let v: serde_json::Value = serde_json::from_str(&text).context("parsing workers.json")?;
    v["workers"]["abc"]["path"]
        .as_str()
        .map(PathBuf::from)
        .context("workers.json has no abc path")
}

/// What one ABC run gave: the output, the seconds, or why it failed.
struct Ran {
    stdout: String,
    seconds: f64,
}

/// Runs the worker on `command` in `dir`. Kills only its own child at the time limit.
#[allow(
    clippy::disallowed_methods,
    reason = "a measured wall time and a limit on a child process of this research command"
)]
fn run_abc(abc: &Path, dir: &Path, command: &str) -> Result<Ran> {
    let limit = if command.contains("collapse") {
        COLLAPSE_LIMIT_S
    } else {
        LIMIT_S
    };
    let t = std::time::Instant::now();
    let mut child = Command::new(abc)
        .args(["-q", command])
        .current_dir(dir)
        .env_clear()
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("starting abc")?;
    let mut out = child.stdout.take().context("abc stdout")?;
    let mut err = child.stderr.take().context("abc stderr")?;
    let read_out = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut out, &mut s);
        s
    });
    let read_err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut err, &mut s);
        s
    });
    let deadline = t + std::time::Duration::from_secs(limit);
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if std::time::Instant::now() > deadline {
            child.kill().context("killing abc")?;
            let _ = child.wait();
            let _ = read_out.join();
            let _ = read_err.join();
            bail!("timeout after {limit} s");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let stdout = read_out.join().unwrap_or_default();
    let stderr = read_err.join().unwrap_or_default();
    let bad = format!("{stdout}\n{stderr}");
    // ABC exits 0 when a command fails; its messages say so.
    if let Some(l) = bad
        .lines()
        .find(|l| l.contains("rror") || l.contains("not ") && l.contains("command"))
    {
        bail!("abc: {}", l.trim());
    }
    Ok(Ran {
        stdout,
        seconds: t.elapsed().as_secs_f64(),
    })
}

/// The number after `key =` on the last line of `print_stats` that has it.
fn stat(text: &str, key: &str) -> Option<u64> {
    text.lines().rev().find_map(|l| {
        let i = l.find(&format!("{key} ="))?;
        let rest = l[i + key.len() + 2..].trim_start();
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        rest[..end].parse().ok()
    })
}

/// One measured AIG: ANDs, levels and our LUT-6 cover.
struct AigRow {
    ands: u64,
    levels: u32,
    luts: usize,
    lut_levels: u32,
}

fn measure_aig(path: &Path) -> Result<AigRow> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let aig = sc_aiger::read(&bytes, &path.display().to_string())
        .map_err(|ds| anyhow::anyhow!("{}: {}", path.display(), ds[0].message))?;
    let mut ir = BitIr::new();
    let (m, _) =
        aig_to_module(&aig, &mut ir, "top").map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let cover = lut_cover(&ir, m, LutMode::Size, &LutOpts::default())
        .map_err(|d| anyhow::anyhow!("lut cover: {}", d.message))?;
    lut_check(&ir, m, &cover, 8, 0x5C_E9F1).map_err(|e| anyhow::anyhow!("lut cover: {e}"))?;
    Ok(AigRow {
        ands: aig.ands.len() as u64,
        levels: aig.levels(),
        luts: cover.luts.len(),
        lut_levels: cover.levels,
    })
}

/// The Bit IR of the step run folder `run` (`run-lower`, `run-sweep`, `run-opt`) as an AIG file.
fn export_stage(work: &Path, step: &str, top: &str, file: &Path) -> Result<()> {
    let run = work.join(format!("run-{step}"));
    let cp = std::fs::read_dir(run.join("checkpoints"))
        .with_context(|| format!("no checkpoint of the step {step} under {}", run.display()))?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "sckpt"))
        .with_context(|| format!("no checkpoint file of the step {step}"))?;
    let scratch = tempfile::tempdir()?;
    let db = crate::footprint::open_db(&cp, scratch.path())?;
    let snap = db.snapshot();
    let ir = snap
        .design
        .ext::<sc_bit::BitIr>(&BIT)
        .context("the checkpoint has no Bit IR")?;
    let m = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == top)
        .with_context(|| format!("no module `{top}`"))?;
    let job = module_job(ir, m).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let (aig, _) = export_job(ir, &job).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let bytes = sc_aiger::write(&aig, sc_aiger::Format::Binary)
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    std::fs::write(file, bytes)?;
    Ok(())
}

/// The table of one circuit. `work` is the folder of its run, before the cleanup.
///
/// # Errors
/// A step checkpoint that is missing, a worker that cannot start.
pub(crate) fn table(work: &Path, id: &str, top: &str, conflicts: u64) -> Result<String> {
    let abc = abc_path()?;
    let dir = work.join("epfl-gap");
    std::fs::create_dir_all(&dir)?;
    let mut out = String::new();
    let _ = writeln!(out, "\nEPFL gap table of {id}");
    let _ = writeln!(
        out,
        "{:<10} {:<30} {:>7} {:>6} {:>7} {:>6} {:>7}",
        "input", "script", "ands", "lev", "luts6", "lutlev", "secs"
    );
    for (stage, step) in [("lower", "lower"), ("sweep", "sweep"), ("opt", "opt")] {
        let file = dir.join(format!("{stage}.aig"));
        if let Err(e) = export_stage(work, step, top, &file) {
            let _ = writeln!(out, "{stage:<10} no input: {e:#}");
            continue;
        }
        let base = measure_aig(&file)?;
        let _ = writeln!(
            out,
            "{stage:<10} {:<30} {:>7} {:>6} {:>7} {:>6}",
            "(as exported)", base.ands, base.levels, base.luts, base.lut_levels
        );
        // The trace of the stage `logic_opt` only on its input.
        if stage == "sweep" {
            trace(&abc, &dir, &file, conflicts, &mut out)?;
        }
        // The scripts on the input of the stage `logic_opt`; the sweep input only.
        if stage != "sweep" {
            continue;
        }
        for (name, kind, script) in scripts(conflicts) {
            let res = row(&abc, &dir, &file, kind, &script);
            match res {
                Ok(r) => {
                    let _ = writeln!(out, "{stage:<10} {name:<30} {r}");
                }
                Err(e) => {
                    let _ = writeln!(out, "{stage:<10} {name:<30} failed: {e:#}");
                }
            }
        }
    }
    Ok(out)
}

fn row(abc: &Path, dir: &Path, input: &Path, kind: Kind, script: &str) -> Result<String> {
    let out_file = dir.join("out.aig");
    let _ = std::fs::remove_file(&out_file);
    let inp = input.file_name().and_then(|n| n.to_str()).context("name")?;
    match kind {
        Kind::Aig => {
            let cmd = format!("read_aiger {inp}; {script}; write_aiger out.aig");
            let ran = run_abc(abc, dir, &cmd)?;
            if !out_file.is_file() {
                bail!("abc wrote no out.aig");
            }
            let m = measure_aig(&out_file)?;
            Ok(format!(
                "{:>7} {:>6} {:>7} {:>6} {:>7.1}",
                m.ands, m.levels, m.luts, m.lut_levels, ran.seconds
            ))
        }
        Kind::Abc => {
            let cmd = format!("read_aiger {inp}; {script}; print_stats");
            let ran = run_abc(abc, dir, &cmd)?;
            let nd = stat(&ran.stdout, "nd").context("no `nd` in print_stats")?;
            let lev = stat(&ran.stdout, "lev").unwrap_or(0);
            Ok(format!(
                "{:>7} {:>6} {:>7} {:>6} {:>7.1}",
                "-", "-", nd, lev, ran.seconds
            ))
            .map(|s| format!("{s}  (abc mapping)"))
        }
    }
}

/// Every command of the scripts of the stage `logic_opt` on `input`, the AIG after each written.
fn trace(abc: &Path, dir: &Path, input: &Path, conflicts: u64, out: &mut String) -> Result<()> {
    let mut cmds: Vec<String> = RECIPE_A.split(';').map(|s| s.trim().to_owned()).collect();
    cmds.extend(sat_sweep(conflicts).split(';').map(|s| s.trim().to_owned()));
    // `&get -n` and `&put` move the network between packages; they are one step with the
    // command between them, so the trace writes after `&put` only.
    let mut script = String::new();
    let mut names = Vec::new();
    let mut in_gia = false;
    let mut n = 0usize;
    for c in &cmds {
        script.push_str(c);
        script.push_str("; ");
        if c.starts_with("&get") {
            in_gia = true;
        }
        if c == "&put" {
            in_gia = false;
        }
        if c.starts_with("&get") {
            continue;
        }
        if in_gia {
            // Write after each gia command through a round trip, then go on in the same
            // network: `&put; write_aiger f; &get -n`.
            let f = format!("t{n}.aig");
            let _ = write!(script, "&put; write_aiger {f}; &get -n; ");
            names.push((c.clone(), f));
        } else {
            let f = format!("t{n}.aig");
            let _ = write!(script, "write_aiger {f}; ");
            names.push((c.clone(), f));
        }
        n += 1;
    }
    let inp = input.file_name().and_then(|n| n.to_str()).context("name")?;
    let cmd = format!("read_aiger {inp}; strash; {script} write_aiger out.aig");
    let ran = run_abc(abc, dir, &cmd);
    if let Err(e) = ran {
        let _ = writeln!(out, "{:<10} trace failed: {e:#}", "sweep");
        return Ok(());
    }
    for (c, f) in names {
        let p = dir.join(&f);
        match measure_aig(&p) {
            Ok(m) => {
                let _ = writeln!(
                    out,
                    "{:<10} {:<30} {:>7} {:>6} {:>7} {:>6}",
                    "trace", c, m.ands, m.levels, m.luts, m.lut_levels
                );
            }
            Err(e) => {
                let _ = writeln!(out, "{:<10} {:<30} failed: {e:#}", "trace", c);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_reads_the_last_line_that_has_the_key() {
        let t = "top : i/o = 256/ 129  lat = 0  nd = 2722  edge = 9000  aig = 14000  lev = 18\n";
        assert_eq!(stat(t, "nd"), Some(2722));
        assert_eq!(stat(t, "lev"), Some(18));
        assert_eq!(stat(t, "and"), None);
        let two = "x nd = 5 lev = 1\ny nd = 7 lev = 2\n";
        assert_eq!(stat(two, "nd"), Some(7));
    }

    #[test]
    fn every_script_has_a_distinct_name_and_the_logic_opt_script_is_in_the_table() {
        let s = scripts(3000);
        let mut names: Vec<_> = s.iter().map(|(n, _, _)| *n).collect();
        let n = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), n);
        assert!(
            s.iter()
                .any(|(_, _, c)| c.contains(&sat_sweep(3000)) && c.contains(RECIPE_A))
        );
    }
}
