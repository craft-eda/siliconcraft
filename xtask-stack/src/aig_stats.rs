//! `bench aig-stats`: the AIG volume and depth of our flow and of the reference, per design.
//!
//! Ours: the checkpoints of `synth.lower`, `synth.remove_unread`, `synth.logic_opt` and the one
//! right before `synth.map` (after `io.read_sdc`, which changes no logic) of the corpus flow. The
//! logic of each module between its sources (input bits, register, cell and instance outputs)
//! and its sinks (output ports, register, cell and instance pins) is one AIG
//! (`sc_bit::aiger::module_job`, an xor as three ANDs); its size is the number of ANDs and its
//! depth the number of ANDs on the longest path ([`levels`]). The counts are given
//!
//! - per module: the sum over the instance tree, every instance of a module counted, with the
//!   deepest module as the depth (a path stops at an instance boundary), and
//! - inlined: the AIG of the design with every instance copied into one module
//!   (`sc_bit::flat::inline_all`). The logic is the per-module-optimised logic; the copy changes
//!   no gate, so its AND count equals the per-module sum and only its depth differs. It is not
//!   flat optimisation (`hier.mode` knows only `keep`, so no flow step optimises the flat
//!   design),
//!
//! each plain and after recipe B (`&fraig -x; &dc2` of the `yosys-abc` next to `SC_YOSYS`, run as
//! a process on the AIGER file of the AIG, never linked); recipe B on the inlined AIG is a real
//! flat optimisation. The nets and pins of the final netlist (flattened, read back with
//! `io.read_verilog`) are the routing volume; the pins are the pin rows of the `sc` database,
//! comparable only between the two sides of this tool.
//!
//! The flow gets the `equiv.clock` and `equiv.resets` of `bench/corpus/pulp-equiv.toml` as knobs
//! (`pulp::synth::equiv_sets`), as `bench corpus synth` passes them, so `synth.hold_constants`
//! (default on) finds the clock and the resets.
//!
//! The reference is the script `bench/reference/aig.ys` (the lines of `synth.ys`, with the `abc`
//! call of Yosys 0.70 written out and `write_aiger` before and after ABC's own steps), its AIGs
//! read with `sc_aiger`, and the nets and pins of its netlist counted the same way. Recipe B
//! runs on the AIG before ABC as well.
//!
//! Every external process runs under `bench corpus measure` with a limit ([`Runner`]); a kill is an
//! error naming the module or step.
//!
//! Scale and parallelism: each module is one unit of work (an AIG and an `abc` process of its
//! own), run on `--threads` workers in module order of result, so the counts are the same at any
//! thread count; the peak memory is the threads times the largest module's AIG and `abc` run.
//! The inlined copy and its recipe B are one serial unit (a measuring helper, as
//! `bench footprint`). Needs `nix develop .#ref`; not part of CI, the tests are.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use sc_aiger::{Aig, Format};
use sc_bit::aiger::{export_job, module_job};
use sc_bit::{BIT, BModuleId, BitIr};
use serde::Serialize;
use serde_json::{Value, json};

/// The reference script.
const SCRIPT: &str = "bench/reference/aig.ys";

/// The options of the command.
pub struct Opts {
    pub designs: Vec<String>,
    pub kit: crate::pulp::kit::Kit,
    pub threads: usize,
    pub out: Option<PathBuf>,
}

/// The time and memory limit of one external process.
#[derive(Clone, Copy)]
struct Limit {
    timeout_s: u64,
    mem_gib: u64,
}

/// `yosys-abc` on one AIG. Source of the three limits: the largest run of each class on
/// `ibex.minimal` (printed as `seen` by every run) was abc 1.3 s and 36 MiB, `sc run` reading
/// the netlist 0.3 s and 63 MiB, Yosys on `aig.ys` 10.7 s and 187 MiB (Yosys 0.70, `--threads 8`,
/// load about 100); the limits are about 100 times those times and 64 times those sizes
/// (rounded), because `cv32e40p.default` has 1.5 times the logic and the recipe on its inlined
/// AIG is not linear. A run that reaches one is an error, never a reason to raise it.
const ABC_LIMIT: Limit = Limit {
    timeout_s: 120,
    mem_gib: 4,
};
/// `sc run` that reads a netlist and flattens it. Source: as [`ABC_LIMIT`].
const READ_LIMIT: Limit = Limit {
    timeout_s: 60,
    mem_gib: 4,
};
/// Yosys on `aig.ys`. Source: as [`ABC_LIMIT`].
const YOSYS_LIMIT: Limit = Limit {
    timeout_s: 1200,
    mem_gib: 16,
};

/// Runs the external processes under the hidden `bench corpus measure`, with limits, and keeps
/// the largest wall time and resident set of each class of process.
pub(crate) struct Runner {
    /// The xtask binary, which runs `bench corpus measure`.
    exe: PathBuf,
    /// `yosys-abc`.
    abc: PathBuf,
    seen: Mutex<BTreeMap<&'static str, (f64, u64)>>,
}

impl Runner {
    fn new(abc: PathBuf) -> Result<Runner> {
        Ok(Runner {
            exe: std::env::current_exe().context("the xtask binary")?,
            abc,
            seen: Mutex::new(BTreeMap::new()),
        })
    }

    /// Runs `argv` in `work` as `name` of class `class`. A kill by a limit, a failed start or a
    /// non-zero exit is an error that names `what` and holds the tail of the log.
    fn run(
        &self,
        class: &'static str,
        lim: Limit,
        work: &Path,
        name: &str,
        what: &str,
        argv: &[String],
    ) -> Result<()> {
        let (m, log) = crate::ref_pnr::measure(
            &self.exe,
            work,
            work,
            name,
            lim.timeout_s,
            lim.mem_gib,
            argv,
        )?;
        if let Ok(mut seen) = self.seen.lock() {
            let e = seen.entry(class).or_insert((0.0, 0));
            e.0 = e.0.max(m.wall_s);
            e.1 = e.1.max(m.sampled_peak_kib.max(m.max_rss_kib) / 1024);
        }
        if let Some(k) = &m.killed {
            bail!(
                "{what}: killed ({k:?}) after {:.0} s; limit {} s and {} GiB; log {}",
                m.wall_s,
                lim.timeout_s,
                lim.mem_gib,
                log.display()
            );
        }
        if m.exit_code != Some(0) {
            bail!(
                "{what}: exit {:?}, signal {:?}; log {}:
{}",
                m.exit_code,
                m.signal,
                log.display(),
                crate::ref_pnr::tail(&log, 20)
            );
        }
        Ok(())
    }

    /// The largest wall time (s) and resident set (MiB) of each class so far.
    fn seen(&self) -> Value {
        let seen = self.seen.lock().map(|g| g.clone()).unwrap_or_default();
        Value::Object(
            seen.into_iter()
                .map(|(k, (w, r))| (k.to_owned(), json!({"max_wall_s": w, "max_rss_mib": r})))
                .collect(),
        )
    }
}

/// The checkpoints of our flow that are counted: the label and the flow step.
const STEPS: [(&str, &str); 4] = [
    ("lower", "lower"),
    ("remove_unread", "sweep"),
    ("logic_opt", "opt"),
    ("map_input", "constraints"),
];

/// The size and depth of an AIG.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Count {
    pub ands: u64,
    pub levels: u32,
}

/// The longest path of AND gates in `aig`, from the inputs and latches to the outputs and the
/// next-state literals of the latches (0 for an AIG without a gate).
pub(crate) fn levels(aig: &Aig) -> u32 {
    let sorted;
    let aig = if aig.is_binary_order() {
        aig
    } else {
        sorted = aig.reencode();
        &sorted
    };
    let mut lvl = vec![0u32; aig.max_var as usize + 1];
    let at = |lvl: &[u32], lit: u32| lvl.get((lit >> 1) as usize).copied().unwrap_or(0);
    for g in &aig.ands {
        let v = 1 + at(&lvl, g.rhs0).max(at(&lvl, g.rhs1));
        if let Some(slot) = lvl.get_mut((g.lhs >> 1) as usize) {
            *slot = v;
        }
    }
    aig.outputs
        .iter()
        .copied()
        .chain(aig.latches.iter().map(|l| l.next))
        .map(|l| at(&lvl, l))
        .max()
        .unwrap_or(0)
}

impl Count {
    pub(crate) fn of(aig: &Aig) -> Count {
        Count {
            ands: aig.ands.len() as u64,
            levels: levels(aig),
        }
    }
}

/// A count plain and after recipe B.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Side {
    pub plain: Count,
    pub recipe_b: Option<Count>,
}

/// The counts of a Bit IR, per module and inlined (every instance copied into one module; the
/// same gates as per module, not a flat optimisation).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct IrStats {
    /// The modules below the top, the top included.
    pub modules: usize,
    /// The modules no instance below the top reaches, which no count includes.
    pub dead_modules: Vec<String>,
    pub per_module: Side,
    pub inlined: Side,
}

/// Recipe B on `aig`: `&fraig -x; &dc2` of `abc` on its AIGER file in `dir`.
pub(crate) fn recipe_b(r: &Runner, aig: &Aig, dir: &Path, tag: &str) -> Result<Aig> {
    if aig.ands.is_empty() || aig.outputs.is_empty() {
        return Ok(aig.clone());
    }
    let (inp, out) = (
        dir.join(format!("{tag}.in.aig")),
        dir.join(format!("{tag}.out.aig")),
    );
    let bytes = sc_aiger::write(aig, Format::Binary)
        .map_err(|d| anyhow::anyhow!("{tag}: write: {}", d.message))?;
    std::fs::write(&inp, bytes)?;
    let script = format!(
        "read {}; &get -n; &fraig -x; &dc2; &put; write_aiger {}",
        inp.display(),
        out.display()
    );
    let argv = [r.abc.display().to_string(), "-c".to_owned(), script];
    r.run(
        "abc",
        ABC_LIMIT,
        dir,
        &format!("abc-{tag}"),
        &format!("abc on {tag}"),
        &argv,
    )?;
    if !out.is_file() {
        bail!("abc on {tag}: wrote no {}", out.display());
    }
    let aig = read_aig(&out)?;
    // The files are the largest thing a module leaves behind.
    let _ = std::fs::remove_file(&inp);
    let _ = std::fs::remove_file(&out);
    Ok(aig)
}

fn read_aig(path: &Path) -> Result<Aig> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    sc_aiger::read(&bytes, &path.display().to_string()).map_err(|ds| {
        anyhow::anyhow!(
            "{}: {}",
            path.display(),
            ds.first().map_or(String::new(), |d| d.message.clone())
        )
    })
}

/// The side of one AIG: plain, and after recipe B when a runner is given.
fn side_of(aig: &Aig, runner: Option<&Runner>, dir: &Path, tag: &str) -> Result<Side> {
    Ok(Side {
        plain: Count::of(aig),
        recipe_b: runner
            .map(|r| recipe_b(r, aig, dir, tag).map(|b| Count::of(&b)))
            .transpose()?,
    })
}

/// The AIG of one module.
fn module_aig(ir: &BitIr, m: BModuleId) -> Result<Aig> {
    let job = module_job(ir, m).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let (aig, _) = export_job(ir, &job).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    Ok(aig)
}

/// The ANDs of module `m` and of everything below it, every instance counted (plain and after
/// recipe B), memoised per module.
fn total(
    m: usize,
    own: &[Side],
    kids: &[Vec<usize>],
    memo: &mut Vec<Option<(u64, Option<u64>)>>,
) -> (u64, Option<u64>) {
    if let Some(v) = memo[m] {
        return v;
    }
    let mut t = (own[m].plain.ands, own[m].recipe_b.map(|b| b.ands));
    for &k in &kids[m] {
        let c = total(k, own, kids, memo);
        t.0 += c.0;
        t.1 = t.1.zip(c.1).map(|(a, b)| a + b);
    }
    memo[m] = Some(t);
    t
}

/// The modules reachable from `top` through instances, each once, in the order of `mods`.
fn reachable(ir: &BitIr, mods: &[BModuleId], top: BModuleId) -> Vec<BModuleId> {
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut stack = vec![top];
    seen.insert(top.raw());
    while let Some(m) = stack.pop() {
        for i in ir.insts_of(m) {
            let c = ir.inst_callee(i);
            if seen.insert(c.raw()) {
                stack.push(c);
            }
        }
    }
    mods.iter()
        .copied()
        .filter(|m| seen.contains(&m.raw()))
        .collect()
}

/// The sum over the instance tree below `top` of the per-module sides: `own[k]` (the side of
/// `live[k]`) once for every instance of the module, the depth the deepest module.
fn tree_sum(ir: &BitIr, live: &[BModuleId], top: BModuleId, own: &[Side]) -> Side {
    let index: std::collections::HashMap<u32, usize> =
        live.iter().enumerate().map(|(i, m)| (m.raw(), i)).collect();
    let kids: Vec<Vec<usize>> = live
        .iter()
        .map(|&m| {
            ir.insts_of(m)
                .into_iter()
                .filter_map(|i| index.get(&ir.inst_callee(i).raw()).copied())
                .collect()
        })
        .collect();
    let mut memo = vec![None; live.len()];
    let (plain, b) = index
        .get(&top.raw())
        .map_or((0, Some(0)), |&t| total(t, own, &kids, &mut memo));
    let deepest = |f: &dyn Fn(&Side) -> Option<u32>| own.iter().filter_map(f).max().unwrap_or(0);
    Side {
        plain: Count {
            ands: plain,
            levels: deepest(&|s| Some(s.plain.levels)),
        },
        recipe_b: b.map(|ands| Count {
            ands,
            levels: deepest(&|s| s.recipe_b.map(|c| c.levels)),
        }),
    }
}

/// The counts of `ir` below its module `top`: per module (one task per module on `threads`
/// workers) and inlined. Modules that no instance below `top` reaches are dead: they are named
/// in `dead_modules` and counted nowhere.
pub(crate) fn analyse(
    ir: &BitIr,
    top: &str,
    runner: Option<&Runner>,
    dir: &Path,
    threads: usize,
) -> Result<IrStats> {
    let mods = ir.modules();
    let top_id = mods
        .iter()
        .copied()
        .find(|&m| ir.module_name(m) == top)
        .with_context(|| {
            format!(
                "no module `{top}` in the Bit IR (modules: {})",
                mods.iter()
                    .take(8)
                    .map(|&m| ir.module_name(m))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
    let live = reachable(ir, &mods, top_id);
    let dead_modules: Vec<String> = mods
        .iter()
        .filter(|m| !live.contains(m))
        .map(|&m| ir.module_name(m).to_owned())
        .collect();
    let results: Vec<Result<Side>> = sc_kernel::run_at(threads, || {
        sc_kernel::map_range(live.len(), |i| {
            let aig = module_aig(ir, live[i])
                .with_context(|| format!("module {}", ir.module_name(live[i])))?;
            side_of(&aig, runner, dir, &format!("m{i}"))
        })
    })
    .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let own = results.into_iter().collect::<Result<Vec<_>>>()?;
    let per_module = tree_sum(ir, &live, top_id, &own);
    let (flat_ir, _) = sc_bit::flat::inline_all(ir, top_id).map_err(anyhow::Error::msg)?;
    let fm = flat_ir.modules();
    let [fm] = fm[..] else {
        bail!("the inlined copy has {} modules", fm.len());
    };
    let aig = module_aig(&flat_ir, fm).context("inlined copy")?;
    let inlined = side_of(&aig, runner, dir, "inlined")?;
    Ok(IrStats {
        modules: live.len(),
        dead_modules,
        per_module,
        inlined,
    })
}

/// Nets and pins of a flattened netlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Volume {
    pub cells: u64,
    pub nets: u64,
    pub pins: u64,
}

/// Reads `netlist` with `sc` (`lib.load`, `io.read_verilog`, `design.flatten`) in `dir` and counts
/// the live instances, nets and pins of the flat design.
fn netlist_volume(
    runner: &Runner,
    sc: &Path,
    sclibs: &[PathBuf],
    netlist: &Path,
    dir: &Path,
) -> Result<Volume> {
    use crate::corpus::step_text;
    std::fs::create_dir_all(dir)?;
    let steps = [
        (
            "load",
            "lib.load",
            json!({"corner": "tt", "sclib": sclibs.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>()}),
        ),
        (
            "netlist",
            "io.read_verilog",
            json!({"files": [netlist.to_string_lossy()]}),
        ),
        ("flatten", "design.flatten", json!({})),
    ];
    let mut text = String::new();
    for (path, command, params) in steps {
        text += &step_text(path, command, &params)?;
        text.push('\n');
    }
    std::fs::write(dir.join("flow.toml"), text)?;
    let argv: Vec<String> = [
        &sc.display().to_string(),
        "run",
        "flow.toml",
        "--color",
        "never",
        "--run-dir",
        "run",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    runner.run(
        "sc_read",
        READ_LIMIT,
        dir,
        "sc-read",
        &format!("reading {} with sc", netlist.display()),
        &argv,
    )?;
    let cp = find_checkpoint(&dir.join("run"), "flatten")
        .with_context(|| format!("no checkpoint of the flat netlist under {}", dir.display()))?;
    let scratch = tempfile::tempdir()?;
    let db = crate::footprint::open_db(&cp, scratch.path())?;
    let snap = db.snapshot();
    let d = &snap.design;
    let live = |alive: &dyn Fn(u32) -> bool, n: u32| (0..n).filter(|&i| alive(i)).count() as u64;
    Ok(Volume {
        cells: live(&|i| *d.insts.alive.get(i), d.insts.len()),
        nets: live(&|i| *d.nets.alive.get(i), d.nets.len()),
        pins: live(&|i| *d.pins.alive.get(i), d.pins.len()),
    })
}

/// The checkpoint file of `step` in the folder of one `sc run`.
fn find_checkpoint(run: &Path, step: &str) -> Option<PathBuf> {
    Some(run.join("checkpoints").join(format!("{step}.sckpt"))).filter(|p| p.is_file())
}

/// One printed line.
struct Line {
    design: String,
    side: &'static str,
    step: String,
    scope: &'static str,
    plain: Count,
    recipe_b: Option<Count>,
}

fn rows_of(design: &str, side: &'static str, step: &str, s: &IrStats, out: &mut Vec<Line>) {
    let mut push = |scope, x: Side| {
        out.push(Line {
            design: design.to_owned(),
            side,
            step: step.to_owned(),
            scope,
            plain: x.plain,
            recipe_b: x.recipe_b,
        });
    };
    push("per module", s.per_module);
    push("inlined", s.inlined);
}

/// The table of the lines.
fn table(lines: &[Line], volumes: &[(String, &'static str, Volume)]) -> String {
    use std::fmt::Write as _;
    let mut t = String::new();
    let cell =
        |c: Option<Count>| c.map_or("-".to_owned(), |c| format!("{} / {}", c.ands, c.levels));
    let _ = writeln!(
        t,
        "{:<18} {:<5} {:<14} {:<11} {:>20} {:>20}",
        "design", "side", "step", "scope", "plain ands/levels", "recipe B ands/levels"
    );
    for l in lines {
        let _ = writeln!(
            t,
            "{:<18} {:<5} {:<14} {:<11} {:>20} {:>20}",
            l.design,
            l.side,
            l.step,
            l.scope,
            cell(Some(l.plain)),
            cell(l.recipe_b)
        );
    }
    let _ = writeln!(
        t,
        "\n{:<18} {:<5} {:>8} {:>8} {:>8}",
        "design", "side", "cells", "nets", "pins"
    );
    for (d, side, v) in volumes {
        let _ = writeln!(
            t,
            "{d:<18} {side:<5} {:>8} {:>8} {:>8}",
            v.cells, v.nets, v.pins
        );
    }
    t
}

/// The reference side of `design`: the AIGs of `aig.ys` and its netlist.
fn reference(
    runner: &Runner,
    root: &Path,
    design: &str,
    dir: &Path,
) -> Result<(Aig, Aig, PathBuf)> {
    let yosys = crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?;
    let hd = crate::ref_synth::env_dir("SC_SKY130_HD")?;
    let cfg: crate::ref_synth::Config = toml::from_str(
        &std::fs::read_to_string(root.join(crate::ref_synth::CONFIG))
            .with_context(|| format!("cannot read {}", crate::ref_synth::CONFIG))?,
    )
    .with_context(|| format!("bad {}", crate::ref_synth::CONFIG))?;
    if cfg
        .design
        .get(design)
        .is_some_and(|d| !d.blackbox.is_empty())
    {
        bail!("{design}: memory macros are not supported by aig-stats");
    }
    std::fs::create_dir_all(dir)?;
    let (pre, post) = (dir.join("pre.aig"), dir.join("post.aig"));
    // `fill` knows the fields of `synth.ys`; the two output files are put in here.
    let template = std::fs::read_to_string(root.join(SCRIPT))
        .with_context(|| format!("cannot read {SCRIPT}"))?
        .replace("{aig_pre}", &pre.display().to_string())
        .replace("{aig_post}", &post.display().to_string());
    let filled = dir.join("aig.template.ys");
    std::fs::write(&filled, template)?;
    let netlist = dir.join("netlist-yosys.v");
    let prepared = crate::ref_synth::prepare_script(
        root,
        &cfg,
        design,
        &filled.display().to_string(),
        &hd,
        dir,
        &netlist,
    )?;
    let argv = [
        yosys.display().to_string(),
        "-q".to_owned(),
        "-s".to_owned(),
        prepared.script_file.display().to_string(),
    ];
    runner.run(
        "yosys",
        YOSYS_LIMIT,
        dir,
        "yosys",
        &format!("yosys on {SCRIPT} for {design}"),
        &argv,
    )?;
    Ok((read_aig(&pre)?, read_aig(&post)?, netlist))
}

/// Runs the command.
///
/// # Errors
/// A missing tool, the flow, a checkpoint that does not load, `abc`, or the output folder.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the designs: ours, the reference, the files"
)]
pub fn run(root: &Path, o: &Opts) -> Result<()> {
    let designs = if o.designs.is_empty() {
        vec!["cv32e40p.default".to_owned(), "ibex.minimal".to_owned()]
    } else {
        o.designs.clone()
    };
    let yosys_root = std::env::var_os("SC_YOSYS")
        .context("SC_YOSYS is not set (run inside `nix develop .#ref`)")?;
    let abc = Path::new(&yosys_root).join("bin/yosys-abc");
    if !abc.is_file() {
        bail!("{} does not exist", abc.display());
    }
    // The variant names its top: the counts start there.
    let out_dir = o
        .out
        .clone()
        .unwrap_or_else(|| root.join("target/bench/aig-stats"));
    std::fs::create_dir_all(&out_dir)?;
    let runner = Runner::new(abc)?;
    let manifest = crate::pulp::manifest::Manifest::parse(&crate::pulp::elaborate::read(
        &root.join(crate::pulp::manifest::MANIFEST),
    )?)?;
    let sc = crate::ref_designs::sc_binary(root)?;
    let kit = crate::pulp::kit::prepare(root, o.kit, &sc)?;
    let mut lines = Vec::new();
    let mut volumes = Vec::new();
    for d in &designs {
        let top = &manifest
            .variant
            .iter()
            .find(|v| &v.id == d)
            .with_context(|| format!("{}: no variant `{d}`", crate::pulp::manifest::MANIFEST))?
            .top;
        let keep: Vec<&str> = STEPS.iter().map(|s| s.1).collect();
        // The clock and resets of the variant, as `bench corpus synth` passes them: without
        // them `synth.hold_constants` has nothing to hold.
        let table = crate::pulp::synth::equiv_table(&std::fs::read_to_string(
            root.join(crate::pulp::synth::EQUIV_TABLE),
        )?)?;
        let entry = table.get(d).with_context(|| {
            format!(
                "{} has no clock and resets for {d}",
                crate::pulp::synth::EQUIV_TABLE
            )
        })?;
        let sets = crate::pulp::synth::equiv_sets(entry)?;
        let logs = crate::footprint::run_flow_to(
            root,
            &crate::footprint::FlowRun {
                kit: o.kit,
                sets: &sets,
                threads: o.threads,
                stop: "verilog",
                keep: &keep,
            },
            d,
        )?;
        let work = tempfile::tempdir()?;
        let mut rows: Vec<Value> = Vec::new();
        for (label, step) in STEPS {
            let Some(cp) = crate::footprint::find(&logs, d, step) else {
                bail!("{d}: no checkpoint of {step} under {}", logs.display());
            };
            let scratch = tempfile::tempdir()?;
            let db = crate::footprint::open_db(&cp, scratch.path())?;
            let snap = db.snapshot();
            let Some(ir) = snap.design.ext::<BitIr>(&BIT) else {
                bail!("{d} {label}: the checkpoint has no Bit IR");
            };
            let stats = analyse(ir, top, Some(&runner), work.path(), o.threads)
                .with_context(|| format!("{d} {label}"))?;
            if !stats.dead_modules.is_empty() {
                println!(
                    "{d} {label}: {} dead modules (no instance below {top} reaches them, not counted): {}",
                    stats.dead_modules.len(),
                    stats.dead_modules.join(", ")
                );
            }
            println!("{d} ours {label}: {}", serde_json::to_string(&stats)?);
            rows_of(d, "ours", label, &stats, &mut lines);
            rows.push(json!({"design": d, "side": "ours", "step": label, "stats": stats}));
        }
        let netlist = std::fs::read_dir(logs.join(d))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .map(|p| p.join("netlist.v"))
            .chain([logs.join(d).join("netlist.v")])
            .find(|p| p.is_file())
            .with_context(|| format!("{d}: our flow kept no netlist"))?;
        let v = netlist_volume(
            &runner,
            &sc,
            &kit.sclibs,
            &netlist,
            &work.path().join("ours-nl"),
        )?;
        println!("{d} ours netlist: {}", serde_json::to_string(&v)?);
        volumes.push((d.clone(), "ours", v));
        rows.push(json!({"design": d, "side": "ours", "step": "netlist", "volume": v}));

        let rdir = work.path().join("reference");
        let (pre, post, rnl) = reference(&runner, root, d, &rdir)?;
        let pre_side = side_of(&pre, Some(&runner), &rdir, "pre")?;
        let post_side = side_of(&post, None, &rdir, "post")?;
        for (label, side) in [("pre_abc", pre_side), ("post_abc", post_side)] {
            println!("{d} reference {label}: {}", serde_json::to_string(&side)?);
            // Yosys flattens before ABC: one module, truly flat.
            lines.push(Line {
                design: d.clone(),
                side: "ref",
                step: label.to_owned(),
                scope: "flat",
                plain: side.plain,
                recipe_b: side.recipe_b,
            });
            rows.push(json!({"design": d, "side": "reference", "step": label, "flat": side}));
        }
        let rv = netlist_volume(&runner, &sc, &kit.sclibs, &rnl, &work.path().join("ref-nl"))?;
        println!("{d} reference netlist: {}", serde_json::to_string(&rv)?);
        volumes.push((d.clone(), "ref", rv));
        rows.push(json!({"design": d, "side": "reference", "step": "netlist", "volume": rv}));
        let doc = json!({
            "design": d, "threads": o.threads, "load1_5_15": crate::pulp::elaborate::load_average(),
            "flow_sets": sets, "top": top, "seen": runner.seen(),
            "notes": [
                "inlined: every instance copied into one module; the gates are those of the per-module flow, not a flat optimisation",
                "recipe_b: &fraig -x; &dc2 of yosys-abc on the AIGER file",
                "pins: pin rows of the sc database, comparable only between the two sides of this tool",
            ],
            "commit": crate::pulp::elaborate::git(root, &["rev-parse", "HEAD"]),
            "rows": rows,
        });
        std::fs::write(
            out_dir.join(format!("{d}.json")),
            serde_json::to_string_pretty(&doc)?,
        )?;
    }
    println!("\nlargest external run: {}", runner.seen());
    print!("\n{}", table(&lines, &volumes));
    Ok(())
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "ports and literals read best as a, b, c"
)]
mod tests {
    use super::*;
    use sc_aiger::AigAnd;

    /// A chain `g1 = i1 & i2; g2 = g1 & i3; g3 = g2 & i4` of three gates plus a side gate of
    /// one level, with outputs on the last gate and on the side gate.
    fn chain() -> Aig {
        Aig {
            max_var: 8,
            inputs: vec![2, 4, 6, 8],
            ands: vec![
                AigAnd {
                    lhs: 10,
                    rhs0: 4,
                    rhs1: 2,
                },
                AigAnd {
                    lhs: 12,
                    rhs0: 10,
                    rhs1: 6,
                },
                AigAnd {
                    lhs: 14,
                    rhs0: 12,
                    rhs1: 8,
                },
                AigAnd {
                    lhs: 16,
                    rhs0: 8,
                    rhs1: 6,
                },
            ],
            outputs: vec![14, 16],
            ..Aig::default()
        }
    }

    #[test]
    fn levels_are_the_longest_and_path() {
        let a = chain();
        assert!(a.is_binary_order());
        assert_eq!(levels(&a), 3);
        assert_eq!(Count::of(&a), Count { ands: 4, levels: 3 });
        // An output on the side gate only: its path has one gate.
        let side = Aig {
            outputs: vec![16],
            ..chain()
        };
        assert_eq!(levels(&side), 1);
        // A complemented literal is on the same path, a constant and an input have no gate.
        let c = Aig {
            outputs: vec![15, 1, 2],
            ..chain()
        };
        assert_eq!(levels(&c), 3);
        let flat = Aig {
            max_var: 1,
            inputs: vec![2],
            outputs: vec![2, 3],
            ..Aig::default()
        };
        assert_eq!(levels(&flat), 0);
    }

    #[test]
    fn a_latch_next_state_counts_as_a_sink() {
        let a = Aig {
            max_var: 4,
            inputs: vec![2],
            latches: vec![sc_aiger::AigLatch {
                lit: 4,
                next: 8,
                reset: sc_aiger::Reset::Zero,
            }],
            ands: vec![
                AigAnd {
                    lhs: 6,
                    rhs0: 4,
                    rhs1: 2,
                },
                AigAnd {
                    lhs: 8,
                    rhs0: 6,
                    rhs1: 4,
                },
            ],
            ..Aig::default()
        };
        assert!(a.is_binary_order());
        assert_eq!(levels(&a), 2);
    }

    /// Three modules: `leaf` (an and), `mid` (two leaves and an xor) and `top` (three mids).
    fn tree() -> BitIr {
        let mut ir = BitIr::new();
        let leaf = ir.add_module("leaf");
        let a = ir.add_input(leaf, "a", 0).unwrap();
        let b = ir.add_input(leaf, "b", 0).unwrap();
        let x = ir.and(leaf, a, b, None).unwrap();
        ir.add_output(leaf, "y", 0, x).unwrap();
        let mid = ir.add_module("mid");
        let a = ir.add_input(mid, "a", 0).unwrap();
        let b = ir.add_input(mid, "b", 0).unwrap();
        let (_, o1) = ir.inst(mid, leaf, "u1", &[a, b]).unwrap();
        let (_, o2) = ir.inst(mid, leaf, "u2", &[o1[0], b]).unwrap();
        let x = ir.xor(mid, o1[0], o2[0], None).unwrap();
        ir.add_output(mid, "y", 0, x).unwrap();
        let top = ir.add_module("top");
        let a = ir.add_input(top, "a", 0).unwrap();
        let b = ir.add_input(top, "b", 0).unwrap();
        let (_, m1) = ir.inst(top, mid, "m1", &[a, b]).unwrap();
        let (_, m2) = ir.inst(top, mid, "m2", &[m1[0], b]).unwrap();
        let (_, m3) = ir.inst(top, mid, "m3", &[m2[0], a]).unwrap();
        ir.add_output(top, "y", 0, m3[0]).unwrap();
        ir
    }

    #[test]
    fn per_module_counts_every_instance_and_inlined_has_the_same_gates() {
        let ir = tree();
        let dir = tempfile::tempdir().unwrap();
        let s = analyse(&ir, "top", None, dir.path(), 1).unwrap();
        // leaf 1, mid 3 (the xor), top 0; the tree has 3 mids with 2 leaves each: 3 * (3 + 2).
        assert_eq!(s.modules, 3);
        assert_eq!(s.per_module.plain.ands, 15);
        // The deepest module is mid: an xor of two instance outputs is two levels.
        assert_eq!(s.per_module.plain.levels, 2);
        // Flat: the three mids chain through the leaves: the xor of each mid is two levels
        // above the leaf output, the leaves chain u1 -> u2: the path is longer than any module.
        let inlined = s.inlined;
        assert_eq!(inlined.plain.ands, 15);
        assert!(
            inlined.plain.levels > s.per_module.plain.levels,
            "{inlined:?}"
        );
    }

    #[test]
    fn a_module_no_instance_reaches_is_dead_and_counted_nowhere() {
        let mut ir = tree();
        // A second top with logic of its own: the counts start at `top` by name.
        let orphan = ir.add_module("orphan");
        let a = ir.add_input(orphan, "a", 0).unwrap();
        let b = ir.add_input(orphan, "b", 0).unwrap();
        let c = ir.add_input(orphan, "c", 0).unwrap();
        let x = ir.and(orphan, a, b, None).unwrap();
        let y = ir.and(orphan, x, c, None).unwrap();
        ir.add_output(orphan, "y", 0, y).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let s = analyse(&ir, "top", None, dir.path(), 1).unwrap();
        assert_eq!(s.dead_modules, vec!["orphan".to_owned()]);
        assert_eq!(s.modules, 3);
        assert_eq!(s.per_module.plain.ands, 15);
        assert_eq!(s.inlined.plain.ands, 15);
        // Asked for by name, the dead module is the top and only it counts.
        let o = analyse(&ir, "orphan", None, dir.path(), 1).unwrap();
        assert_eq!(o.per_module.plain, Count { ands: 2, levels: 2 });
        assert_eq!(o.dead_modules.len(), 3);
        // A top that is not in the Bit IR is an error that says so.
        let e = analyse(&ir, "nope", None, dir.path(), 1).unwrap_err();
        assert!(e.to_string().contains("no module `nope`"), "{e}");
    }

    /// The lines of a script that count: not comments, not blank.
    fn commands(text: &str) -> Vec<&str> {
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect()
    }

    #[test]
    fn the_reference_script_is_synth_ys_with_only_the_abc_call_changed() {
        use crate::ref_synth::{Config, Paths, fill};
        let cfg: Config = toml::from_str(include_str!("../../bench/reference/synth.toml")).unwrap();
        let d = &cfg.design["mac4"];
        let l = &cfg.library[&d.library];
        let fill_with = |t: &str| {
            fill(
                t,
                d,
                l,
                &Paths {
                    sources: &[PathBuf::from("/s/a.sv")],
                    options: &["-G N=3".to_owned()],
                    lib: Path::new("/l/x.lib"),
                    constr_file: Path::new("/c.txt"),
                    out: Path::new("/o.v"),
                    golden_map: Path::new("/m.v"),
                },
            )
            .unwrap()
        };
        let synth = fill_with(include_str!("../../bench/reference/synth.ys"));
        let aig = fill_with(
            &include_str!("../../bench/reference/aig.ys")
                .replace("{aig_pre}", "/pre.aig")
                .replace("{aig_post}", "/post.aig"),
        );
        let (a, b) = (commands(&synth), commands(&aig));
        assert_eq!(a.len(), b.len(), "{synth}\n{aig}");
        let mut abc = 0;
        for (x, y) in a.iter().zip(&b) {
            if x.starts_with("abc ") {
                abc += 1;
                let head = "abc -D 2000 -constr /c.txt -liberty /l/x.lib";
                assert!(x.starts_with(head) && y.starts_with(head), "{x}\n{y}");
                // The default script of `help abc` with `-D`: `dretime; retime -o D`.
                let step = "scorr;dc2;dretime;retime,-o,2000;strash;write_aiger,/post.aig";
                assert!(y.contains(step), "{y}");
                assert!(y.contains("-script +strash;write_aiger,/pre.aig;"), "{y}");
            } else {
                assert_eq!(x, y);
            }
        }
        assert_eq!(abc, 1);
    }

    #[test]
    fn the_counts_do_not_depend_on_the_thread_count() {
        let ir = tree();
        let dir = tempfile::tempdir().unwrap();
        let first = analyse(&ir, "top", None, dir.path(), 1).unwrap();
        for threads in [2, 8] {
            assert_eq!(
                analyse(&ir, "top", None, dir.path(), threads).unwrap(),
                first,
                "{threads} threads"
            );
        }
    }

    #[test]
    fn the_inlined_depth_follows_the_path_through_instances() {
        // top: y = (a & b) & c, split over two modules: and2 instances in a chain.
        let mut ir = BitIr::new();
        let and2 = ir.add_module("and2");
        let a = ir.add_input(and2, "a", 0).unwrap();
        let b = ir.add_input(and2, "b", 0).unwrap();
        let x = ir.and(and2, a, b, None).unwrap();
        ir.add_output(and2, "y", 0, x).unwrap();
        let top = ir.add_module("top");
        let a = ir.add_input(top, "a", 0).unwrap();
        let b = ir.add_input(top, "b", 0).unwrap();
        let c = ir.add_input(top, "c", 0).unwrap();
        let (_, o1) = ir.inst(top, and2, "u1", &[a, b]).unwrap();
        let (_, o2) = ir.inst(top, and2, "u2", &[o1[0], c]).unwrap();
        ir.add_output(top, "y", 0, o2[0]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let s = analyse(&ir, "top", None, dir.path(), 1).unwrap();
        assert_eq!(s.per_module.plain, Count { ands: 2, levels: 1 });
        assert_eq!(s.inlined.plain, Count { ands: 2, levels: 2 });
    }
}
