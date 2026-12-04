//! `oracle logic-script`: the native ports of `sc-logic` against ABC on the script of the `abc`
//! worker of the stage `logic_opt`, on real job inputs.
//!
//! The script is `RECIPE_A` (`strash; balance; rewrite; ...; resub -K 6 -N 2`), then
//! `&get -n; &fraig -x -C <conflicts>; &dc2; &put`. The command compares, for each input AIG:
//!
//! - `recipe`: ABC `RECIPE_A` against `sc_logic::recipe::command_in` for each command, in one
//!   scratch session of a job-local Bit IR (as `sc_synth::logic_opt::native` runs a job);
//! - `sweep`: ABC `RECIPE_A; &get -n; &fraig -x -C n; &put` against the same session continued by
//!   `&get -n` and `fraig_in`;
//! - `dc2`: the same script with `&dc2` against the session continued by `dc2_in`.
//!
//! A row has the AND count and depth of both sides, whether the two networks are isomorphic
//! (node for node from the outputs, `sc_logic::isomorphic`), and the wall time and peak resident
//! set of each side. Both sides are processes that read and write an AIGER file (ours is the
//! hidden `logic-script-one`), so the times count the same work. The peak is the `VmHWM` of the
//! process, polled every millisecond until it exits.
//!
//! For a job that is not isomorphic the command runs ABC on each prefix of the script and ours
//! step by step (`recipe::command_in`, the answer after each command) and reports the first command after which they differ.
//! Inputs are the AIG files of the folders given with `--dir` (the jobs that
//! the stage `logic_opt` sends to the worker, dumped by the `record` mode of `sc_fake_abc`, see
//! below) and, with `--epfl`, the AIGER files of the EPFL suite (`SC_EPFL`).
//!
//! To dump the jobs of a design: write `record` to `<sc_fake_abc>.mode` and the folder to
//! `<sc_fake_abc>.record_dir`, point the `abc` entry of a worker manifest to it, and run the
//! flow. Every job file of the first pass is written once. The reference is the ABC of
//! the `yosys-abc` of `SC_YOSYS` (the worker; `--pin`: `SC_ABC`, the berkeley-abc of the parity
//! rows), in `nix develop .#ref`; nothing is stored in the repository.

#![allow(
    clippy::many_single_char_names,
    reason = "a, o, x, d are the networks of ABC, ours, the input and the dc2 answer"
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use sc_aiger::{Aig, Format};
use sc_bit::BitIr;
use sc_bit::aiger::aig_to_module;
use sc_bit::flat::Serial;
use sc_kernel::Job;
use sc_logic::plain::{abc_read_order, aig_of};
use sc_logic::recipe::{
    RECIPE_A_COMMANDS, ScriptError, command_in, current_in, fraig_script_in, sweep_in,
};
use sc_logic::{BitNet, Faults, OpenReport, depth, isomorphic, reachable_gates};

/// The conflicts of `&fraig -C`, as `logic_opt.conflicts` defaults (3000).
pub const CONFLICTS: u64 = 3000;

/// The wall limit of one process.
const LIMIT: Duration = Duration::from_mins(30);

/// A measured process.
#[derive(Clone, Debug, Default)]
pub struct Run {
    pub wall_s: f64,
    pub rss_kib: u64,
    pub ok: bool,
}

/// One side of one stage.
#[derive(Clone, Debug, Default)]
pub struct Side {
    pub ands: u32,
    pub depth: u32,
    pub run: Run,
}

/// One input.
#[derive(Clone, Debug, Default)]
pub struct Row {
    pub name: String,
    pub ands_in: u32,
    pub abc: Side,
    pub ours: Side,
    pub iso: bool,
    pub sweep_abc: Side,
    pub sweep_ours: Side,
    pub sweep_iso: bool,
    /// ABC with `&dc2` after the sweep.
    pub dc2_abc: Side,
    /// Ours with `&dc2` after the sweep (`sc_logic::recipe::sweep_in`).
    pub dc2_ours: Side,
    pub dc2_iso: bool,
    /// The first command after which the two differ, for `recipe` and for `sweep`.
    pub first_recipe: Option<String>,
    pub first_sweep: Option<String>,
    /// For a job that is not isomorphic: whether the recipe is, with the network renumbered
    /// between the commands (`commands_renumbered`).
    pub iso_renumbered: Option<bool>,
}

fn rss_kib(pid: u32) -> Option<u64> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let l = s.lines().find(|l| l.starts_with("VmHWM:"))?;
    l.split_whitespace().nth(1)?.parse().ok()
}

/// Runs `cmd`, polling its peak resident set. Output goes to `log`.
#[allow(clippy::disallowed_methods, reason = "a timing report, not a result")]
fn measure(mut cmd: Command, log: &Path) -> Result<(Run, String)> {
    let out = std::fs::File::create(log).with_context(|| log.display().to_string())?;
    let err = out.try_clone()?;
    let t = Instant::now();
    let mut child = cmd.stdout(out).stderr(err).stdin(Stdio::null()).spawn()?;
    let pid = child.id();
    let mut peak = 0;
    let status = loop {
        if let Some(r) = rss_kib(pid) {
            peak = peak.max(r);
        }
        if let Some(s) = child.try_wait()? {
            break Some(s);
        }
        if t.elapsed() > LIMIT {
            child.kill().ok();
            child.wait().ok();
            break None;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let ok = status.is_some_and(|s| s.success())
        && !text.contains("Error")
        && !text.contains("Cannot")
        && !text.contains("not defined");
    Ok((
        Run {
            wall_s: t.elapsed().as_secs_f64(),
            rss_kib: peak,
            ok,
        },
        text,
    ))
}

fn load(path: &Path) -> Result<Aig> {
    let bytes = std::fs::read(path).with_context(|| path.display().to_string())?;
    sc_aiger::read(&bytes, &path.display().to_string())
        .map_err(|d| anyhow::anyhow!("{}: {}", path.display(), d[0].message))
}

/// Runs `f` on a scratch session of a job-local Bit IR built from `aig` in the node order of ABC
/// after `read_aiger; strash`, as `sc_synth::logic_opt::native` does for a job.
fn in_session<T>(aig: &Aig, f: impl FnOnce(&mut BitNet<&mut BitIr>) -> Result<T>) -> Result<T> {
    let read = abc_read_order(aig).map_err(|e| anyhow::anyhow!(e.0))?;
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&read, &mut ir, "job").map_err(|d| anyhow::anyhow!("{d:?}"))?;
    let (mut net, report) = BitNet::open_scratch_with(&mut ir, m, &Serial, Faults::default())
        .map_err(|d| anyhow::anyhow!("{d:?}"))?;
    if report != OpenReport::default() {
        bail!("the job is not strashed: {report:?}");
    }
    f(&mut net)
}

/// The gates that the outputs of `aig` read and its depth, on a scratch session of the model as
/// it is (a network of the traits: the inputs are the nodes `1..=n`).
fn counts(aig: &Aig) -> Result<(u32, u32)> {
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(aig, &mut ir, "job").map_err(|d| anyhow::anyhow!("{d:?}"))?;
    let (net, _) =
        BitNet::open_scratch(&mut ir, m, &Serial).map_err(|d| anyhow::anyhow!("{d:?}"))?;
    Ok((reachable_gates(&net), depth(&net)))
}

/// Whether two models are the same network from the outputs, node for node
/// ([`sc_logic::isomorphic`] on two scratch sessions).
fn same(a: &Aig, b: &Aig) -> Result<bool> {
    let (mut ia, mut ib) = (BitIr::new(), BitIr::new());
    let (ma, _) = aig_to_module(a, &mut ia, "a").map_err(|d| anyhow::anyhow!("{d:?}"))?;
    let (mb, _) = aig_to_module(b, &mut ib, "b").map_err(|d| anyhow::anyhow!("{d:?}"))?;
    let (na, _) =
        BitNet::open_scratch(&mut ia, ma, &Serial).map_err(|d| anyhow::anyhow!("{d:?}"))?;
    let (nb, _) =
        BitNet::open_scratch(&mut ib, mb, &Serial).map_err(|d| anyhow::anyhow!("{d:?}"))?;
    Ok(isomorphic(&na, &nb))
}

/// The answer after each of `cmds`, all in one session.
fn commands_on(aig: &Aig, cmds: &[&str]) -> Result<Vec<Aig>> {
    in_session(aig, |net| {
        cmds.iter()
            .map(|c| {
                command_in(net, c).map_err(|e| anyhow::anyhow!(e.0))?;
                aig_of(&*net).map_err(|e| anyhow::anyhow!(e.0))
            })
            .collect()
    })
}

/// The answer after the commands of the recipe, the model written and read again between the
/// commands (a new session for each), so each one sees the node order of `read_aiger; strash`.
fn commands_renumbered(aig: &Aig) -> Result<Aig> {
    let mut cur = aig.clone();
    for c in RECIPE_A_COMMANDS {
        cur = commands_on(&cur, &[c])?.remove(0);
    }
    Ok(cur)
}

fn side(x: &Aig, run: Run) -> Result<Side> {
    let (ands, depth) = counts(x)?;
    Ok(Side { ands, depth, run })
}

/// ABC on `input` with `script`, answer in `out`.
fn abc(abc_bin: &Path, input: &Path, script: &str, out: &Path, work: &Path) -> Result<(Aig, Run)> {
    let _ = std::fs::remove_file(out);
    let mut c = Command::new(abc_bin);
    c.arg("-c").arg(format!(
        "read_aiger {}; {script}; write_aiger {}",
        input.display(),
        out.display()
    ));
    let (run, _) = measure(c, &work.join("abc.log"))?;
    if !run.ok || !out.exists() {
        bail!("abc failed on `{script}` ({})", input.display());
    }
    Ok((load(out)?, run))
}

/// Our side: the hidden `logic-script-one` in a child process of this executable.
fn ours(
    input: &Path,
    with_sweep: bool,
    renumber: bool,
    dc2: bool,
    out: &Path,
    work: &Path,
) -> Result<(Aig, Run)> {
    let _ = std::fs::remove_file(out);
    let mut c = Command::new(std::env::current_exe()?);
    c.args(["oracle", "logic-script-one", "--input"])
        .arg(input)
        .arg("--output")
        .arg(out)
        .args(["--conflicts", &CONFLICTS.to_string()]);
    if with_sweep {
        c.arg("--sweep");
    }
    if renumber {
        c.arg("--renumber");
    }
    if dc2 {
        c.arg("--dc2");
    }
    let (run, text) = measure(c, &work.join("ours.log"))?;
    if !run.ok || !out.exists() {
        bail!("ours failed on {}: {}", input.display(), text.trim());
    }
    Ok((load(out)?, run))
}

/// The hidden child: the script of `sc-logic` on one file.
pub fn one(
    input: &Path,
    output: &Path,
    with_sweep: bool,
    conflicts: u64,
    renumber: bool,
    dc2: bool,
) -> Result<()> {
    let aig = load(input)?;
    let script_error = |e: ScriptError| anyhow::anyhow!("{e:?}");
    let out = if renumber {
        if with_sweep || dc2 {
            bail!("--renumber runs the recipe only: it takes neither --sweep nor --dc2");
        }
        commands_renumbered(&aig)?
    } else if dc2 && !with_sweep {
        bail!("--dc2 follows the sweep: give --sweep too");
    } else {
        in_session(&aig, |net| {
            let current = current_in(net).map_err(script_error)?;
            let job = Job::default();
            if !with_sweep {
                Ok(current)
            } else if dc2 {
                sweep_in(net, conflicts, &job).map_err(script_error)
            } else {
                fraig_script_in(net, conflicts, &job).map_err(script_error)?;
                aig_of(&*net).map_err(|e| anyhow::anyhow!(e.0))
            }
        })?
    };
    let bytes = sc_aiger::write(&out, Format::Binary).map_err(|d| anyhow::anyhow!("{d:?}"))?;
    std::fs::write(output, bytes)?;
    Ok(())
}

/// The first command after which ABC and ours differ on `input`.
fn first_divergence(abc_bin: &Path, input: &Path, work: &Path, sweep_too: bool) -> Result<String> {
    let steps = commands_on(&load(input)?, &RECIPE_A_COMMANDS)?;
    let mut script = String::from("strash");
    let mut prev = work.join("prev.aig");
    for (k, c) in RECIPE_A_COMMANDS.iter().enumerate() {
        script.push_str("; ");
        script.push_str(c);
        let cur = work.join("p.aig");
        let (theirs, _) = abc(abc_bin, input, &script, &cur, work)?;
        if !same(&theirs, &steps[k])? {
            // The command alone, on the file that ABC wrote after the command before (the node
            // order of `read_aiger; strash`, the order of the parity rows): does the port agree
            // there?
            let alone = if k == 0 {
                "same input".to_owned()
            } else {
                let (t1, _) = abc(
                    abc_bin,
                    &prev,
                    &format!("strash; {c}"),
                    &work.join("q.aig"),
                    work,
                )?;
                let o1 = commands_on(&load(&prev)?, &[c])?.remove(0);
                if same(&t1, &o1)? {
                    "port agrees on the file order of the input".to_owned()
                } else {
                    format!(
                        "port differs on the file order too: ANDs abc {} ours {}",
                        counts(&t1)?.0,
                        counts(&o1)?.0
                    )
                }
            };
            return Ok(format!(
                "{} (command {} of {}; ANDs abc {} ours {}; {alone})",
                c,
                k + 1,
                RECIPE_A_COMMANDS.len(),
                counts(&theirs)?.0,
                counts(&steps[k])?.0
            ));
        }
        std::fs::copy(&cur, &prev)?;
        prev = work.join("prev.aig");
    }
    if sweep_too {
        return Ok("&fraig -x".to_owned());
    }
    Ok("none".to_owned())
}

fn grade(abc_bin: &Path, input: &Path, name: &str, work: &Path) -> Result<Row> {
    let work = work.join(name);
    std::fs::create_dir_all(&work)?;
    let x = load(input)?;
    let mut row = Row {
        name: name.to_owned(),
        ands_in: counts(&x)?.0,
        ..Row::default()
    };
    let recipe = "strash; balance; rewrite; refactor; balance; rewrite; rewrite -z; balance; \
                  refactor -z; rewrite -z; balance; resub -K 6 -N 2";
    let fraig = format!("{recipe}; &get -n; &fraig -x -C {CONFLICTS}; &put");
    let (a, ra) = abc(abc_bin, input, recipe, &work.join("a.aig"), &work)?;
    let a_recipe = a.clone();
    let (o, ro) = ours(input, false, false, false, &work.join("o.aig"), &work)?;
    row.iso = same(&a, &o)?;
    row.abc = side(&a, ra)?;
    row.ours = side(&o, ro)?;
    let (a, ra) = abc(abc_bin, input, &fraig, &work.join("as.aig"), &work)?;
    let (o, ro) = ours(input, true, false, false, &work.join("os.aig"), &work)?;
    row.sweep_iso = same(&a, &o)?;
    row.sweep_abc = side(&a, ra)?;
    row.sweep_ours = side(&o, ro)?;
    let dc2 = format!("{recipe}; &get -n; &fraig -x -C {CONFLICTS}; &dc2; &put");
    let (d, rd) = abc(abc_bin, input, &dc2, &work.join("ad.aig"), &work)?;
    row.dc2_abc = side(&d, rd)?;
    let (od, rod) = ours(input, true, false, true, &work.join("od.aig"), &work)?;
    row.dc2_iso = same(&d, &od)?;
    row.dc2_ours = side(&od, rod)?;
    if !row.iso {
        // The same script with the network renumbered between the commands.
        let (r, _) = ours(input, false, true, false, &work.join("or.aig"), &work)?;
        row.iso_renumbered = Some(same(&a_recipe, &r)?);
        row.first_recipe = Some(first_divergence(abc_bin, input, &work, false)?);
    }
    if row.iso && !row.sweep_iso {
        row.first_sweep = Some("&fraig -x".to_owned());
    } else if !row.iso && !row.sweep_iso {
        row.first_sweep.clone_from(&row.first_recipe);
    }
    Ok(row)
}

/// The input files: `*.aig` of the folders, and with `epfl` the AIGER files of the EPFL suite.
fn inputs(dirs: &[PathBuf], epfl: bool) -> Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    for d in dirs {
        let tag = d
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let mut files: Vec<PathBuf> = std::fs::read_dir(d)
            .with_context(|| d.display().to_string())?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "aig"))
            .collect();
        files.sort();
        for f in files {
            let stem = f
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            out.push((format!("{tag}/{stem}"), f));
        }
    }
    if epfl {
        let root = PathBuf::from(std::env::var_os("SC_EPFL").context("SC_EPFL is not set")?);
        for rel in [
            "arithmetic/adder.aig",
            "arithmetic/bar.aig",
            "arithmetic/max.aig",
            "arithmetic/multiplier.aig",
            "random_control/priority.aig",
            "random_control/voter.aig",
        ] {
            let name = Path::new(rel)
                .file_stem()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            out.push((format!("epfl/{name}"), root.join(rel)));
        }
    }
    Ok(out)
}

/// The summary text of the rows.
pub fn summary(rows: &[Row]) -> String {
    let n = rows.len();
    let mut s = String::new();
    let iso = rows.iter().filter(|r| r.iso).count();
    let siso = rows.iter().filter(|r| r.sweep_iso).count();
    let diso = rows.iter().filter(|r| r.dc2_iso).count();
    let sum = |f: &dyn Fn(&Row) -> u32| rows.iter().map(f).sum::<u32>();
    let _ = writeln!(
        s,
        "jobs {n}; ANDs in {}..{}",
        rows.iter().map(|r| r.ands_in).min().unwrap_or(0),
        rows.iter().map(|r| r.ands_in).max().unwrap_or(0)
    );
    let _ = writeln!(
        s,
        "isomorphic after RECIPE_A: {iso}/{n}; after +&fraig -x: {siso}/{n}; after +&dc2: {diso}/{n}"
    );
    let _ = writeln!(
        s,
        "total ANDs RECIPE_A: abc {} ours {}; +fraig: abc {} ours {}; +fraig+&dc2: abc {} ours {}",
        sum(&|r| r.abc.ands),
        sum(&|r| r.ours.ands),
        sum(&|r| r.sweep_abc.ands),
        sum(&|r| r.sweep_ours.ands),
        sum(&|r| r.dc2_abc.ands),
        sum(&|r| r.dc2_ours.ands)
    );
    let mut big: Vec<&Row> = rows.iter().collect();
    big.sort_by_key(|r| std::cmp::Reverse(r.ands_in));
    for r in big.iter().take(5) {
        let _ = writeln!(
            s,
            "largest {} ({} ANDs): recipe abc {:.2}s {} MiB, ours {:.2}s {} MiB; +fraig abc {:.2}s {} MiB, ours {:.2}s {} MiB",
            r.name,
            r.ands_in,
            r.abc.run.wall_s,
            r.abc.run.rss_kib / 1024,
            r.ours.run.wall_s,
            r.ours.run.rss_kib / 1024,
            r.sweep_abc.run.wall_s,
            r.sweep_abc.run.rss_kib / 1024,
            r.sweep_ours.run.wall_s,
            r.sweep_ours.run.rss_kib / 1024
        );
    }
    let renum = rows
        .iter()
        .filter(|r| r.iso_renumbered == Some(true))
        .count();
    let nonisos = rows.iter().filter(|r| r.iso_renumbered.is_some()).count();
    if nonisos > 0 {
        let _ = writeln!(
            s,
            "not isomorphic after RECIPE_A: {nonisos}; isomorphic when the network is renumbered between commands: {renum}"
        );
    }
    let mut firsts: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    for r in rows {
        if let Some(f) = &r.first_sweep {
            let key = f.split(" (").next().unwrap_or(f).to_owned();
            *firsts.entry(key).or_default() += 1;
        }
    }
    for (k, v) in firsts {
        let _ = writeln!(s, "first divergence at `{k}`: {v} jobs");
    }
    s
}

fn tsv(rows: &[Row]) -> String {
    let mut s = String::from(
        "name\tands_in\tabc_ands\tours_ands\tabc_depth\tours_depth\tiso\tabc_s\tours_s\tabc_kib\tours_kib\t\
         fraig_abc_ands\tfraig_ours_ands\tfraig_abc_depth\tfraig_ours_depth\tfraig_iso\tfraig_abc_s\tfraig_ours_s\t\
         fraig_abc_kib\tfraig_ours_kib\tdc2_abc_ands\tdc2_abc_depth\tdc2_ours_ands\tdc2_iso\tfirst_recipe\tfirst_sweep\tiso_renumbered\n",
    );
    for r in rows {
        let _ = writeln!(
            s,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.3}\t{:.3}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.3}\t{:.3}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            r.name,
            r.ands_in,
            r.abc.ands,
            r.ours.ands,
            r.abc.depth,
            r.ours.depth,
            r.iso,
            r.abc.run.wall_s,
            r.ours.run.wall_s,
            r.abc.run.rss_kib,
            r.ours.run.rss_kib,
            r.sweep_abc.ands,
            r.sweep_ours.ands,
            r.sweep_abc.depth,
            r.sweep_ours.depth,
            r.sweep_iso,
            r.sweep_abc.run.wall_s,
            r.sweep_ours.run.wall_s,
            r.sweep_abc.run.rss_kib,
            r.sweep_ours.run.rss_kib,
            r.dc2_abc.ands,
            r.dc2_abc.depth,
            r.dc2_ours.ands,
            r.dc2_iso,
            r.first_recipe.as_deref().unwrap_or("-"),
            r.first_sweep.as_deref().unwrap_or("-"),
            r.iso_renumbered.map_or("-".to_owned(), |b| b.to_string()),
        );
    }
    s
}

/// `cargo xtask oracle logic-script`.
pub fn run(
    root: &Path,
    dirs: &[PathBuf],
    epfl: bool,
    max_ands: Option<u32>,
    pin: bool,
) -> Result<()> {
    let env = |name: &str| -> Result<PathBuf> {
        Ok(PathBuf::from(std::env::var_os(name).with_context(
            || format!("{name} is not set (run inside `nix develop .#ref`)"),
        )?))
    };
    // The worker of the stage `logic_opt` is the `yosys-abc` of the Yosys package; `--pin` runs the
    // berkeley-abc of `nix/abc.nix` (the one of the parity rows) instead.
    let abc_bin = if pin {
        env("SC_ABC")?.join("bin/abc")
    } else {
        env("SC_YOSYS")?.join("bin/yosys-abc")
    };
    println!("abc: {}", abc_bin.display());
    let all = inputs(dirs, epfl)?;
    if all.is_empty() {
        bail!("no input: give --dir FOLDER (job files) or --epfl");
    }
    let work = root.join("target/oracle/logic-script");
    std::fs::create_dir_all(&work)?;
    let mut res = Vec::new();
    for (name, path) in &all {
        if let Some(m) = max_ands
            && load(path)
                .and_then(|x| counts(&x))
                .is_ok_and(|(ands, _)| ands > m)
        {
            continue;
        }
        let r = grade(&abc_bin, path, &name.replace('/', "__"), &work).map(|mut r| {
            r.name.clone_from(name);
            r
        });
        if let Err(e) = &r {
            eprintln!("{name}: {e:#}");
        }
        res.push(r);
    }
    let failed = res.iter().filter(|r| r.is_err()).count();
    let rows: Vec<Row> = res.into_iter().filter_map(Result::ok).collect();
    std::fs::write(work.join("rows.tsv"), tsv(&rows))?;
    print!("{}", summary(&rows));
    println!("rows: {}", work.join("rows.tsv").display());
    if failed > 0 {
        bail!("{failed} inputs failed to run");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, iso: bool, sweep_iso: bool) -> Row {
        Row {
            name: name.to_owned(),
            ands_in: 10,
            abc: Side {
                ands: 5,
                ..Side::default()
            },
            ours: Side {
                ands: 6,
                ..Side::default()
            },
            iso,
            sweep_iso,
            first_sweep: (!sweep_iso).then(|| "rewrite -z (command 6 of 11)".to_owned()),
            ..Row::default()
        }
    }

    #[test]
    fn the_summary_counts_isomorphic_jobs_and_divergences() {
        let s = summary(&[row("a", true, true), row("b", false, false)]);
        assert!(
            s.contains("isomorphic after RECIPE_A: 1/2; after +&fraig -x: 1/2"),
            "{s}"
        );
        assert!(s.contains("abc 10 ours 12"), "{s}");
        assert!(
            s.contains("first divergence at `rewrite -z`: 1 jobs"),
            "{s}"
        );
    }

    /// `a & b & c` built two ways and read by two outputs: the script merges the copies.
    fn redundant() -> sc_logic::inc::IncAig {
        use sc_logic::prelude::*;
        let mut x = sc_logic::inc::IncAig::new(3);
        let (a, b, c) = (x.input(0), x.input(1), x.input(2));
        let ab = x.and(a, b);
        let left = x.and(ab, c);
        let bc = x.and(b, c);
        let right = x.and(a, bc);
        x.push_output(left);
        x.push_output(right);
        x
    }

    /// The child on `x` with the flags, read back.
    fn child(x: &sc_logic::inc::IncAig, sweep: bool, dc2: bool) -> Result<Aig> {
        let dir = tempfile::tempdir().unwrap();
        let inp = dir.path().join("in.aig");
        std::fs::write(&inp, sc_aiger::write(&x.to_aig(), Format::Binary).unwrap()).unwrap();
        let out = dir.path().join("out.aig");
        one(&inp, &out, sweep, 100, false, dc2)?;
        load(&out)
    }

    #[test]
    fn the_child_writes_the_recipe_that_the_networks_in_memory_give() {
        let x = redundant();
        let y = child(&x, false, false).unwrap();
        let want = sc_logic::parity::via_inc(&x, &RECIPE_A_COMMANDS).unwrap();
        assert!(isomorphic(&sc_logic::from_aig(&y).unwrap(), &want));
        let n = counts(&y).unwrap().0;
        assert!(n < x.num_gates(), "{n} gates");
    }

    #[test]
    fn the_child_writes_the_whole_script_that_the_networks_in_memory_give() {
        let x = redundant();
        let y = child(&x, true, true).unwrap();
        let (_, last) =
            sc_logic::parity::script_via_inc(&x.to_aig(), 2, 100, &Job::default()).unwrap();
        assert!(isomorphic(
            &sc_logic::from_aig(&y).unwrap(),
            &sc_logic::from_aig(&last).unwrap()
        ));
        let n = counts(&y).unwrap().0;
        assert!(n < x.num_gates(), "{n} gates");
    }

    #[test]
    fn a_flag_that_the_child_cannot_apply_is_refused() {
        let x = redundant();
        let dir = tempfile::tempdir().unwrap();
        let inp = dir.path().join("in.aig");
        std::fs::write(&inp, sc_aiger::write(&x.to_aig(), Format::Binary).unwrap()).unwrap();
        let out = dir.path().join("out.aig");
        let e = one(&inp, &out, true, 100, true, false).unwrap_err();
        assert!(e.to_string().contains("--renumber"), "{e}");
        let e = one(&inp, &out, false, 100, false, true).unwrap_err();
        assert!(e.to_string().contains("--dc2"), "{e}");
        assert!(!out.exists());
    }
}
