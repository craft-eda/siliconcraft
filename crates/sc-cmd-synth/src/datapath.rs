//! The stage `datapath`: the architecture of every adder region, chosen from the times of a trial
//! map, before the map.
//!
//! The step runs on the flat Bit IR after the stage `logic_opt` and `io.read_sdc` and before
//! The stage `map`. The estimate (E3 of the design page) is a trial map of the Bit IR with the
//! area-flow pass only (no exact pass, no self-check), written into a fork of the database and
//! timed by the step model M1 of the flow with the SDC of the design and no wire: from it each adder region
//! reads the arrival at its operand role nets and the required time and load at its result role
//! nets. The ranking is the ground truth of `adder_truth.rs`: each candidate of
//! `AdderArch::datapath_candidates` (the pruned catalogue without the ripple adder) is built alone, mapped as the flow maps and timed at those times. The
//! rule is the least area that meets the required times, else the best worst slack. The regions
//! are chosen against times that assume the other regions stay as they are, so one more trial
//! (on the Bit IR with the choices made) undoes each region that moved to a slower adder and
//! then misses a required time. The regions that stay are rebuilt in one batch
//! (`sc_synth::datapath::rebuild`): one index, one replacement, one removal.
//!
//! Parallel: the candidates of all regions are one list of tasks by cost (`try_map_costed`);
//! the trial map and the timer build are parallel as they are in the stage `map`; the reads of the
//! times of the regions are serial (the provider takes `&mut self`), one call for each region
//! sized by its own gates; the undo decision is one comparison per region. Memory: threads
//! times the largest candidate module, plus one netlist in a fork of the database while a trial
//! is timed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Stability};
use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_bit::{BIT, BitIr, Lit};
use sc_core::id::{DpRegionId, NetId};
use sc_core::names::NameLookup as _;
use sc_db::{Db, LibSet};
use sc_kernel::{Ctx, Env, fail_in};
use sc_pass::{NoCheck, run_pass};
use sc_synth::codes::{SYN1403, SYN1404, SYN1408, SYN1409, SYN1410, SYN1411, SYN1412};
use sc_synth::datapath::{AdderSite, Skip};
use sc_synth::prefix::AdderArch;
use sc_synth::timing::ModuleNets;
use sc_synth::{
    BitSubject, DatapathKnobs, FS_INF, Fs, LitNets, MapKnobs, MapOpts, MatchLib, fs_of_ps,
    map_design,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use crate::datapath_pass::Datapath as DatapathPass;
use sc_timing::Timing;

/// The parameters of the stage `datapath`: none. The knobs `datapath`, `map`, `synth`, `timing`,
/// `wire` and `opt` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DatapathParams {}

/// The output of the stage `datapath`.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub(crate) struct Datapath {
    /// Whether `datapath.select` was on. Off, every count is 0 and nothing changed.
    pub enabled: bool,
    /// The adder regions of the Bit IR.
    pub regions: u64,
    /// The regions with an intact boundary, whose architecture the step chose.
    pub sites: u64,
    /// The regions rebuilt as another architecture than the one they had.
    pub chosen: u64,
    /// The regions that keep the architecture they had.
    pub kept: u64,
    /// The regions moved to a slower architecture by the first choice and put back by the second
    /// trial.
    pub undone: u64,
    /// The candidate adders mapped and timed.
    pub timed: u64,
    /// The regions left as lowered, by reason.
    pub skipped: BTreeMap<String, u64>,
    /// The regions of each architecture family after the step.
    pub by_family: BTreeMap<String, u64>,
    /// The gates the new adders hold.
    pub gates_made: u64,
    /// The gates of the old adders that were removed.
    pub gates_killed: u64,
    /// The trial maps made (1, or 2 with a choice to judge).
    pub trials: u64,
    /// One entry for each adder region, in region order: what the step read, timed and chose.
    pub report: Vec<RegionReport>,
}

/// The least, the greatest and the spread of a set of times, in ps.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub(crate) struct Profile {
    /// The least time, in ps.
    pub min: f64,
    /// The greatest time, in ps.
    pub max: f64,
    /// The greatest minus the least, in ps.
    pub spread: f64,
}

/// One candidate architecture of a region as the ranking timed it.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub(crate) struct CandidateReport {
    /// The architecture.
    pub arch: String,
    /// The worst slack at the result nets with the times of the trial map (the least over the
    /// required times of the results; `null` for a candidate the ranking left out).
    pub slack_ps: Option<f64>,
    /// The area of the mapped candidate in um2 (`null` for a candidate the ranking left out).
    pub area_um2: Option<f64>,
}

/// What the stage `datapath` did with one adder region.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub(crate) struct RegionReport {
    /// The name of the region record (module path and region name).
    pub region: String,
    /// The operand width.
    pub width: u32,
    /// `skipped`, `excluded`, `forced`, `chosen` (another architecture than it had), `undone`
    /// (put back by the second trial) or `kept`.
    pub status: String,
    /// The reason of a skipped region (the reasons of `SYN1402`).
    pub skip: Option<String>,
    /// The architecture the region had.
    pub base: Option<String>,
    /// The architecture the region has after the step.
    pub chosen: Option<String>,
    /// The candidates the ranking timed, in the order of the catalogue.
    pub candidates: Vec<CandidateReport>,
    /// The arrival of the trial map at the operand bits.
    pub operand_arrival: Option<Profile>,
    /// The required time of the trial map at the result bits (those that have one).
    pub result_required: Option<Profile>,
}

#[allow(clippy::cast_precision_loss, reason = "times of a few seconds in fs")]
pub(crate) fn ps(fs: Fs) -> f64 {
    fs as f64 / 1000.0
}

pub(crate) fn profile(v: impl Iterator<Item = Fs>) -> Option<Profile> {
    let (mut lo, mut hi, mut any) = (FS_INF, i64::MIN, false);
    for t in v {
        any = true;
        lo = lo.min(t);
        hi = hi.max(t);
    }
    any.then(|| Profile {
        min: ps(lo),
        max: ps(hi),
        spread: ps(hi - lo),
    })
}

/// The name of the record of a region.
pub(crate) fn region_name(d: &sc_db::Design, r: DpRegionId) -> String {
    d.name(*d.dp_regions.name.get(r.raw())).to_owned()
}

/// What `datapath.force` and `datapath.exclude` say, by site.
#[derive(Debug, Default)]
pub(crate) struct Controls {
    pub(crate) force: BTreeMap<usize, AdderArch>,
    pub(crate) exclude: BTreeSet<usize>,
}

/// Reads the entries of `datapath.force` and `datapath.exclude` against the regions of the
/// design.
pub(crate) fn controls(
    knobs: &DatapathKnobs,
    design: &sc_db::Design,
    sites: &[AdderSite],
    skipped: &[(DpRegionId, Skip)],
) -> Result<Controls, Diagnostic> {
    let mut c = Controls::default();
    if knobs.force.is_empty() && knobs.exclude.is_empty() {
        return Ok(c);
    }
    let site_of: BTreeMap<String, usize> = sites
        .iter()
        .enumerate()
        .map(|(k, s)| (region_name(design, s.region), k))
        .collect();
    let skip_of: BTreeMap<String, Skip> = skipped
        .iter()
        .map(|&(r, why)| (region_name(design, r), why))
        .collect();
    let find = |entry: &str, name: &str| -> Result<usize, Diagnostic> {
        if let Some(&k) = site_of.get(name) {
            return Ok(k);
        }
        if let Some(why) = skip_of.get(name) {
            return Err(Diagnostic::new(
                SYN1411,
                format!(
                    "`{entry}`: region `{name}` is left as lowered ({}) and cannot be controlled",
                    why.name()
                ),
            ));
        }
        let known: Vec<&str> = site_of
            .keys()
            .chain(skip_of.keys())
            .take(12)
            .map(String::as_str)
            .collect();
        Err(Diagnostic::new(
            SYN1409,
            format!(
                "`{entry}`: no adder region is named `{name}` (adder regions: {})",
                known.join(", ")
            ),
        ))
    };
    let mut seen: BTreeSet<usize> = BTreeSet::new();
    for e in &knobs.force {
        let Some((r, a)) = e
            .split_once('=')
            .filter(|(r, a)| !r.is_empty() && !a.is_empty())
        else {
            return Err(Diagnostic::new(
                SYN1408,
                format!("`{e}` is not `<region>=<architecture>`"),
            ));
        };
        let k = find(e, r)?;
        if !seen.insert(k) {
            return Err(Diagnostic::new(
                SYN1412,
                format!("region `{r}` is named twice"),
            ));
        }
        let cat = AdderArch::catalogue(sites[k].live());
        let Some(arch) = cat.iter().copied().find(|x| x.name() == a) else {
            let names: Vec<String> = cat.iter().map(|x| x.name()).collect();
            return Err(Diagnostic::new(
                SYN1410,
                format!(
                    "`{e}`: region `{r}` cannot take `{a}` (architectures: {})",
                    names.join(", ")
                ),
            ));
        };
        c.force.insert(k, arch);
    }
    for e in &knobs.exclude {
        if e.is_empty() || e.contains('=') {
            return Err(Diagnostic::new(
                SYN1408,
                format!("`{e}` is not a region name"),
            ));
        }
        let k = find(e, e)?;
        if !seen.insert(k) {
            return Err(Diagnostic::new(
                SYN1412,
                format!("region `{e}` is named twice"),
            ));
        }
        c.exclude.insert(k);
    }
    Ok(c)
}

pub(crate) struct DatapathCmd;

/// The times a region reads from a trial: arrivals of its operand nodes, required times and
/// loads of its outputs.
pub(crate) struct Times {
    pub(crate) arrive: BTreeMap<u32, Fs>,
    pub(crate) required: Vec<Fs>,
    pub(crate) load: Vec<f64>,
}

/// A trial map timed: the provider, its table and the netlist design.
pub(crate) struct Trial {
    pub(crate) prov: sc_kernel::Lease<Timing>,
    pub(crate) nets: LitNets,
}

/// The map options of the flow from the knobs, with `exact` exact passes.
#[allow(
    clippy::expect_used,
    reason = "the knob registry keeps map.cut_size in 2..=6, map.priority_cuts in 1..=64"
)]
pub(crate) fn map_opts(map: &MapKnobs, exact: u8) -> MapOpts {
    MapOpts {
        cut_size: u8::try_from(map.cut_size).expect("map.cut_size is in 2..=6"),
        priority_cuts: u16::try_from(map.priority_cuts).expect("map.priority_cuts is in 1..=64"),
        node_limit: sc_bit::MAX_NODES,
        multi_output: map.multi_output == "on",
        scan: None,
        exact_passes: exact,
    }
}

/// Lends `env` to a context over `db` for one call, and takes both back when it returns or
/// unwinds: the call needs a [`Ctx`] (the timing remap is a command body) and the pass holds the
/// environment only.
fn with_ctx<R>(env: &mut Env, db: Db, f: impl FnOnce(&mut Ctx) -> R) -> (R, Db) {
    struct Back<'a> {
        env: &'a mut Env,
        ctx: Ctx,
    }
    impl Drop for Back<'_> {
        fn drop(&mut self) {
            *self.env = std::mem::take(&mut self.ctx.env);
        }
    }
    let ctx = Ctx {
        db,
        env: std::mem::take(env),
    };
    let mut back = Back { env, ctx };
    let r = f(&mut back.ctx);
    let db = std::mem::take(&mut back.ctx.db);
    (r, db)
}

/// Maps `bit` with `opts` into a fork of `db` and times the netlist: the estimate.
pub(crate) fn trial(
    env: &mut Env,
    db: &Db,
    an: &mut sc_kernel::Analyses,
    bit: &BitIr,
    lib: &MatchLib,
    libs: &LibSet,
    opts: &MapOpts,
) -> Result<Trial, Diagnostic> {
    let mut fork = db.fork();
    let mut t = fork.begin();
    let mapped = match map_design(bit, lib, libs, opts, &mut t) {
        Ok(m) => m,
        Err(diags) => {
            drop(t);
            return Err(fail_in(env, diags, "the trial map"));
        }
    };
    let _ = t.commit("synth.datapath trial");
    // The timing remap of the flow runs on the trial, so the times are those of the netlist that
    // the flow reaches and not of the first cover (which is slower by the rounds of the remap).
    let (remapped, fork) = with_ctx(env, fork, sc_cmd_timing::remap_rounds);
    remapped?;
    let nets = mapped.stats.lit_nets.clone();
    // The times are those of the step model of the flow (`step_model`: the delay of each arc
    // at its gain, a net above the gain target priced as an ideal buffer tree), not the tables
    // at the loads of a netlist that has no buffer trees and no sizing yet.
    let knobs = env.knobs.clone();
    let prov = an.lease::<Timing>(&fork, env, (), knobs)?;
    Ok(Trial { prov, nets })
}

/// The literal of `l` or of its complement that has a net in `e`.
pub(crate) fn with_net(e: &ModuleNets, l: Lit) -> Lit {
    if e.net(l).is_some() { l } else { l.not() }
}

/// The slack of the driver of each literal of `lits` (nets of `e`, which may be a copy of the
/// module the timer holds): the k-th time a literal is asked for is the k-th copy of its gate,
/// and more asks than copies read the last one.
pub(crate) fn slack_in(
    timing: &mut Timing,
    e: &ModuleNets,
    lits: &[Lit],
    job: &sc_kernel::Job,
) -> Result<Vec<f64>, Diagnostic> {
    let mut seen: BTreeMap<u32, usize> = BTreeMap::new();
    let mut nets: Vec<Option<NetId>> = Vec::with_capacity(lits.len());
    for &l in lits {
        let k = seen.entry(l.raw()).or_insert(0);
        let rows = e.nets_of(l);
        nets.push(rows.get(*k).or(rows.last()).map(|r| r.1));
        *k += 1;
    }
    let known: Vec<NetId> = nets.iter().flatten().copied().collect();
    let mut slack = timing.net_slack(&known, job)?.into_iter();
    Ok(nets
        .iter()
        .map(|n| n.map_or(f64::NAN, |_| slack.next().unwrap_or(f64::NAN)))
        .collect())
}

/// The times of every site from `trial`.
pub(crate) fn site_times(
    env: &Env,
    trial: &mut Trial,
    sites: &[AdderSite],
) -> Result<Vec<Times>, Diagnostic> {
    let mut out = Vec::with_capacity(sites.len());
    for s in sites {
        env.job.check()?;
        let Some(e) = trial.nets.module(s.module) else {
            out.push(Times {
                arrive: BTreeMap::new(),
                required: vec![FS_INF; s.outs.len()],
                load: vec![0.0; s.outs.len()],
            });
            continue;
        };
        let mut leaf_nodes: Vec<u32> =
            s.a.iter()
                .chain(&s.b)
                .chain(std::iter::once(&s.cin))
                .map(|l| l.node().raw())
                .filter(|n| *n != 0)
                .collect();
        leaf_nodes.sort_unstable();
        leaf_nodes.dedup();
        let inputs: Vec<Lit> = leaf_nodes
            .iter()
            .map(|&n| with_net(e, Lit::new(sc_bit::NodeId::new(n), false)))
            .collect();
        let outputs: Vec<Lit> = s.outs.iter().map(|&l| with_net(e, l)).collect();
        // The remap replaces cells, so the tag of a region is not read from the cells: the
        // times are those of the nets (the required time is the least of all the readers).
        let leaf_nets: Vec<Option<NetId>> = inputs.iter().map(|&l| e.net(l)).collect();
        let root_nets: Vec<Option<NetId>> = outputs.iter().map(|&l| e.net(l)).collect();
        let b = trial
            .prov
            .boundary(e.module, &[], &leaf_nets, &root_nets, &env.job)?;
        let arrive = leaf_nodes
            .iter()
            .zip(&b.arrival)
            .map(|(&n, &t)| {
                (
                    n,
                    if t.is_nan() {
                        0
                    } else {
                        fs_of_ps(t).unwrap_or(0)
                    },
                )
            })
            .collect();
        let required = b
            .required
            .iter()
            .map(|&r| {
                if r.is_nan() || r.is_infinite() {
                    FS_INF
                } else {
                    fs_of_ps(r).unwrap_or(FS_INF)
                }
            })
            .collect();
        let load = b
            .load_ff
            .iter()
            .map(|&c| if c.is_nan() || c < 0.0 { 0.0 } else { c })
            .collect();
        out.push(Times {
            arrive,
            required,
            load,
        });
    }
    Ok(out)
}

#[allow(clippy::cast_precision_loss, reason = "counts far below 2^53")]
fn metrics(ctx: &mut Ctx, out: &Datapath) {
    let mut rows: Vec<(String, f64)> = vec![
        ("enabled".to_owned(), f64::from(u8::from(out.enabled))),
        ("regions".to_owned(), out.regions as f64),
        ("sites".to_owned(), out.sites as f64),
        ("chosen".to_owned(), out.chosen as f64),
        ("kept".to_owned(), out.kept as f64),
        ("undone".to_owned(), out.undone as f64),
        ("timed".to_owned(), out.timed as f64),
        ("gates_made".to_owned(), out.gates_made as f64),
        ("gates_killed".to_owned(), out.gates_killed as f64),
        ("trials".to_owned(), out.trials as f64),
    ];
    for (k, v) in &out.skipped {
        rows.push((format!("skipped_{k}"), *v as f64));
    }
    for (k, v) in &out.by_family {
        rows.push((format!("family_{k}"), *v as f64));
    }
    for (name, v) in rows {
        ctx.env
            .events
            .metric(None, &format!("synth.datapath.{name}"), v);
    }
}

impl Command<Ctx> for DatapathCmd {
    type Params = DatapathParams;
    type Output = Datapath;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.datapath",
            "Choose the architecture of every adder region from the times of a trial map",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "datapath", "map", "synth", "run.self_check", "check", "sat", "opt", "timing", "wire",
            ],
            &[],
        )
        .with_description(
            "Chooses the prefix architecture of every adder region of the Bit IR from the arrival times at its operands and the required times at its results, and rebuilds the region as that architecture. The step runs on the flat Bit IR after the stage `logic_opt` and `io.read_sdc` and before the stage `map`, and does nothing when `datapath.select` is off.\n\n\
            The estimate is a trial map of the whole Bit IR with the area-flow pass only (no exact pass, no check), followed by the timing remap of the flow (`opt.remap_timing`, its rounds), timed with the step model of the flow (`step_model`, the one `opt.remap_timing` uses: the delay of each arc at its gain, an ideal buffer tree on a net above the gain target) with the constraints of the design and no wire; the tables at the real loads of a netlist with no buffer trees and no sizing read several ns too slow on the late paths. Each adder region reads from it the arrival at its operand role nets and the required time and load at its result role nets. Each candidate of the region, at most `datapath.max_candidates` of the catalogue of prefix graphs (the Pareto set by levels, fanout, tracks and cells, with Brent-Kung always in), is built alone, mapped as the stage `map` maps and timed by the netlist timer with those times at its operands and results. The region takes the candidate of least area that meets every required time, else the one with the best worst slack, ties by area and then by the order of the catalogue. A region without a constraint takes the smallest candidate.\n\n\
            The regions are chosen against times that assume the others stay as they are, so a second trial map judges the choice: a region that moved to an architecture with more levels than the one it had and then misses a required time at its results goes back to its architecture. The regions that change are rebuilt in one batch: the new adders are built in the Bit IR with the region tag, with `run.self_check` on, each is compared with the region it replaces by simulation on the operand role nodes (all zeros, all ones, full propagate, a carry generated or killed at each bit, and random patterns; a difference is `SYN1401` and the design is as it was), the readers of the old results move to the new ones and the old gates are removed. A region whose boundary is not intact is left as lowered and counted by reason (`SYN1402`): the boundary check requires that every gate of the region reads only gates of the region, operand role nodes or constants, and that the logic outside reads only its sum and carry-out role nodes.\n\n\
            The command fails on any error and leaves the design as it was. It does not map the design: the stage `map` does, from the Bit IR this step leaves.",
        )
        .with_see_also(&["synthesize", "io.read_sdc"])
        .with_diagnostics(&[
            "SYN0001", "SYN0006", "SYN1401", "SYN1402", "SYN1403", "SYN1404", "SYN1405", "SYN1406", "SYN1407", "SYN1408", "SYN1409", "SYN1410", "SYN1411", "SYN1412", "APP1450",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["estimate", "rank", "judge", "rebuild"])
        .with_optional_phases(&["verify"])
        .with_summary(&["synth.datapath.sites", "synth.datapath.chosen"])
        .with_facts(
            contract("synth.datapath").requires,
            contract("synth.datapath").provides,
            contract("synth.datapath").invalidates,
        )
    }

    fn run(&self, ctx: &mut Ctx, _: DatapathParams) -> Result<Datapath, Diagnostic> {
        ctx.env.job.check()?;
        // The pipeline of the step may leave the pass out; then nothing is chosen and every
        // count is 0.
        let out = if ctx
            .env
            .pipeline_plan(&[DatapathPass::META.name])
            .has(DatapathPass::META.name)
        {
            choose_architectures(&mut ctx.env, &mut ctx.db)?
        } else {
            Datapath::default()
        };
        metrics(ctx, &out);
        Ok(out)
    }
}

/// The body of the stage `datapath`, which the pass test host runs too: with `datapath.select`
/// on, the pass `datapath` runs through the runner on the Bit IR and the library set of `db`
/// (it reads the constraints and the region records there, times trial maps and rebuilds the
/// adders that change), and what it chose is committed in one transaction: the Bit IR and the
/// architecture of each region. With `datapath.select` off nothing is chosen and every count is
/// 0.
///
/// # Errors
/// `SYN1403` without a Bit IR, `SYN1404` without a library set, and whatever the runner and the
/// pass raise. The design is as it was.
pub(crate) fn choose_architectures(env: &mut Env, db: &mut Db) -> Result<Datapath, Diagnostic> {
    if !DatapathKnobs::from_values(&env.knobs)?.select {
        return Ok(Datapath::default());
    }
    let snap = db.snapshot();
    let design = &snap.design;
    let Some(bit) = design.ext::<BitIr>(&BIT) else {
        return Err(Diagnostic::new(
            SYN1403,
            "the design holds no Bit IR: run the stage `lower` of `synthesize` first",
        ));
    };
    if design.libs.is_none() {
        return Err(Diagnostic::new(
            SYN1404,
            "the design holds no library set: run `lib.load` first",
        ));
    }
    let mut subject = BitSubject {
        ir: bit.clone(),
        regions: design.dp_regions.clone(),
        libs: design.libs.clone(),
        tops: Vec::new(),
        kept: Vec::new(),
    };
    let mut pass = DatapathPass::new(db);
    run_pass(env, &mut pass, &mut subject, &NoCheck)?;
    let (out, picks, rebuilt) = (
        std::mem::take(&mut pass.out),
        std::mem::take(&mut pass.picks),
        pass.rebuilt,
    );
    drop(pass);
    if rebuilt {
        let mut t = db.begin();
        if let Err(e) = t.set_extension(Arc::new(subject.ir)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        for (region, code) in picks {
            if let Err(e) = t.set_dp_arch(region, code) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
        }
        let _ = t.commit("synth.datapath");
    }
    Ok(out)
}
