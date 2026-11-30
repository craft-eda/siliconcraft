//! `synth.datapath`: the architecture of every adder region, chosen from the times of a trial
//! map, before the map.
//!
//! The step runs on the flat Bit IR after `synth.logic_opt` and `io.read_sdc` and before
//! `synth.map`. The estimate (E3 of the design page) is a trial map of the Bit IR with the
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
//! the trial map and the timer build are parallel as they are in `synth.map`; the reads of the
//! times of the regions are serial (the provider takes `&mut self`), one call for each region
//! sized by its own gates; the undo decision is one comparison per region. Memory: threads
//! times the largest candidate module, plus one netlist in a fork of the database while a trial
//! is timed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::{Diagnostic, Severity};
use sc_api::knob::Knobs;
use sc_bit::{BIT, BitIr, Lit};
use sc_check::CheckKnobs;
use sc_core::id::DpRegionId;
use sc_core::names::NameLookup as _;
use sc_db::{ArithKind, LibSet};
use sc_kernel::{Ctx, TaskKey};
use sc_synth::adders::pick;
use sc_synth::codes::{
    SYN0001, SYN1402, SYN1403, SYN1404, SYN1406, SYN1407, SYN1408, SYN1409, SYN1410, SYN1411,
    SYN1412,
};
use sc_synth::datapath::{AdderSite, Pick, Skip, adder_sites, rebuild};
use sc_synth::prefix::AdderArch;
use sc_synth::timing::ModuleNets;
use sc_synth::{
    DatapathKnobs, DontUse, FS_INF, Fs, LitNets, MapKnobs, MapOpts, MatchLib, SynthKnobs, fs_of_ps,
    map_design,
};
use sc_timing::{TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::adder_truth::{Spec, Truth};
use super::rtl::contract;
use sc_kernel::fail;
use sc_opt::provider::{NetlistTiming, ProviderScope};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(DatapathCmd));
}

/// The parameters of `synth.datapath`: none. The knobs `datapath`, `map`, `synth`, `timing`,
/// `wire` and `opt` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DatapathParams {}

/// The output of `synth.datapath`.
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

/// What `synth.datapath` did with one adder region.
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
fn ps(fs: Fs) -> f64 {
    fs as f64 / 1000.0
}

fn profile(v: impl Iterator<Item = Fs>) -> Option<Profile> {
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
fn region_name(d: &sc_db::Design, r: DpRegionId) -> String {
    d.name(*d.dp_regions.name.get(r.raw())).to_owned()
}

/// What `datapath.force` and `datapath.exclude` say, by site.
#[derive(Debug, Default)]
struct Controls {
    force: BTreeMap<usize, AdderArch>,
    exclude: BTreeSet<usize>,
}

/// Reads the entries of `datapath.force` and `datapath.exclude` against the regions of the
/// design.
fn controls(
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
struct Times {
    arrive: BTreeMap<u32, Fs>,
    required: Vec<Fs>,
    load: Vec<f64>,
}

/// A trial map timed: the provider, its table and the netlist design.
struct Trial {
    prov: sc_kernel::Lease<NetlistTiming>,
    nets: LitNets,
}

/// The map options of the flow from the knobs, with `exact` exact passes.
#[allow(
    clippy::expect_used,
    reason = "the knob registry keeps map.cut_size in 2..=6, map.priority_cuts in 1..=64"
)]
fn map_opts(map: &MapKnobs, exact: u8) -> MapOpts {
    MapOpts {
        cut_size: u8::try_from(map.cut_size).expect("map.cut_size is in 2..=6"),
        priority_cuts: u16::try_from(map.priority_cuts).expect("map.priority_cuts is in 1..=64"),
        node_limit: sc_bit::MAX_NODES,
        multi_output: map.multi_output == "on",
        scan: None,
        exact_passes: exact,
    }
}

/// Maps `bit` with `opts` into a fork of the database and times the netlist: the estimate.
fn trial(
    ctx: &mut Ctx,
    an: &mut sc_kernel::Analyses,
    bit: &BitIr,
    lib: &MatchLib,
    libs: &LibSet,
    opts: &MapOpts,
) -> Result<Trial, Diagnostic> {
    let mut fork = ctx.db.fork();
    let mut t = fork.begin();
    let mapped = match map_design(bit, lib, libs, opts, &mut t) {
        Ok(m) => m,
        Err(diags) => {
            drop(t);
            return Err(fail(ctx, diags, "the trial map"));
        }
    };
    let _ = t.commit("synth.datapath trial");
    // The timing remap of the flow runs on the trial, so the times are those of the netlist that
    // the flow reaches and not of the first cover (which is slower by the rounds of the remap).
    let saved = std::mem::replace(&mut ctx.db, fork);
    let remapped = sc_cmd_timing::remap_rounds(ctx);
    fork = std::mem::replace(&mut ctx.db, saved);
    remapped?;
    let nets = mapped.stats.lit_nets.clone();
    // The times are those of the step model of the flow (`step_model`: the delay of each arc
    // at its gain, a net above the gain target priced as an ideal buffer tree), not the tables
    // at the loads of a netlist that has no buffer trees and no sizing yet.
    let knobs = ctx.env.knobs.clone();
    let prov = an.lease::<NetlistTiming>(
        &fork,
        &mut ctx.env,
        ProviderScope::Trial(Box::new(mapped.stats.lit_nets)),
        knobs,
    )?;
    Ok(Trial { prov, nets })
}

/// The literal of `l` or of its complement that has a net in `e`.
fn with_net(e: &ModuleNets, l: Lit) -> Lit {
    if e.net(l).is_some() { l } else { l.not() }
}

/// The times of every site from `trial`.
fn site_times(ctx: &Ctx, trial: &mut Trial, sites: &[AdderSite]) -> Result<Vec<Times>, Diagnostic> {
    let mut out = Vec::with_capacity(sites.len());
    for s in sites {
        ctx.env.job.check()?;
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
        let gates: &[sc_core::id::InstId] = &[];
        let b = trial
            .prov
            .times_in(e, gates, &inputs, &outputs, &ctx.env.job)?;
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
            .load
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
            "Chooses the prefix architecture of every adder region of the Bit IR from the arrival times at its operands and the required times at its results, and rebuilds the region as that architecture. The step runs on the flat Bit IR after `synth.logic_opt` and `io.read_sdc` and before `synth.map`, and does nothing when `datapath.select` is off.\n\n\
            The estimate is a trial map of the whole Bit IR with the area-flow pass only (no exact pass, no check), followed by the timing remap of the flow (`opt.remap_timing`, its rounds), timed with the step model of the flow (`step_model`, the one `opt.remap_timing` uses: the delay of each arc at its gain, an ideal buffer tree on a net above the gain target) with the constraints of the design and no wire; the tables at the real loads of a netlist with no buffer trees and no sizing read several ns too slow on the late paths. Each adder region reads from it the arrival at its operand role nets and the required time and load at its result role nets. Each candidate of the region, at most `datapath.max_candidates` of the catalogue of prefix graphs (the Pareto set by levels, fanout, tracks and cells, with Brent-Kung always in), is built alone, mapped as `synth.map` maps and timed by the netlist timer with those times at its operands and results. The region takes the candidate of least area that meets every required time, else the one with the best worst slack, ties by area and then by the order of the catalogue. A region without a constraint takes the smallest candidate.\n\n\
            The regions are chosen against times that assume the others stay as they are, so a second trial map judges the choice: a region that moved to an architecture with more levels than the one it had and then misses a required time at its results goes back to its architecture. The regions that change are rebuilt in one batch: the new adders are built in the Bit IR with the region tag, with `run.self_check` on, each is compared with the region it replaces by simulation on the operand role nodes (all zeros, all ones, full propagate, a carry generated or killed at each bit, and random patterns; a difference is `SYN1401` and the design is as it was), the readers of the old results move to the new ones and the old gates are removed. A region whose boundary is not intact is left as lowered and counted by reason (`SYN1402`): the boundary check requires that every gate of the region reads only gates of the region, operand role nodes or constants, and that the logic outside reads only its sum and carry-out role nodes.\n\n\
            The command fails on any error and leaves the design as it was. It does not map the design: `synth.map` does, from the Bit IR this step leaves.",
        )
        .with_examples(const { &[
            Example::flow(
                "Choose the adders of a design with an adder",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "elaborate"
params = { top = ["sel_reg"] }

[[step]]
path = "lower"
command = "synth.lower"

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/sel_reg.sdc"] }

[[step]]
path = "datapath"
command = "synth.datapath"
"#,
            ).with_worker(),
        ]})
        .with_see_also(&["synth.lower", "synth.logic_opt", "synth.map", "io.read_sdc"])
        .with_diagnostics(&[
            "SYN0001", "SYN1401", "SYN1402", "SYN1403", "SYN1404", "SYN1405", "SYN1406", "SYN1407", "SYN1408", "SYN1409", "SYN1410", "SYN1411", "SYN1412", "APP1450",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["estimate", "rank", "judge", "rebuild", "verify"])
        .with_summary(&["synth.datapath.sites", "synth.datapath.chosen"])
        .with_facts(
            contract("synth.datapath").requires,
            contract("synth.datapath").provides,
            contract("synth.datapath").invalidates,
        )
    }

    #[allow(
        clippy::too_many_lines,
        clippy::too_many_arguments,
        reason = "one command: knobs, estimate, rank, judge, rebuild, commit"
    )]
    fn run(&self, ctx: &mut Ctx, _: DatapathParams) -> Result<Datapath, Diagnostic> {
        let mut an = sc_kernel::take(&mut ctx.env);
        let r = datapath(ctx, &mut an);
        sc_kernel::put_back(&mut ctx.env, an, r)
    }
}

/// The step on the analyses of the session: the provider of each trial map is leased from them
/// and dropped when its times are read.
#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "one command: knobs, estimate, rank, judge, rebuild, commit"
)]
fn datapath(ctx: &mut Ctx, an: &mut sc_kernel::Analyses) -> Result<Datapath, Diagnostic> {
    {
        ctx.env.job.check()?;
        let knobs = DatapathKnobs::from_values(&ctx.env.knobs)?;
        let mut out = Datapath {
            enabled: knobs.select,
            ..Datapath::default()
        };
        if !knobs.select {
            metrics(ctx, &out);
            return Ok(out);
        }
        let map = MapKnobs::from_values(&ctx.env.knobs)?;
        SynthKnobs::from_values(&ctx.env.knobs)?;
        CheckKnobs::from_values(&ctx.env.knobs)?;
        let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
        };
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(bit) = design.ext::<BitIr>(&BIT) else {
            return Err(Diagnostic::new(
                SYN1403,
                "the design holds no Bit IR: run `synth.lower` first",
            ));
        };
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                SYN1404,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let lib = match MatchLib::new(libs, &dont_use) {
            Ok(l) => l,
            Err(diags) => return Err(fail(ctx, diags, "reading the usable library")),
        };
        let is_add = |r: DpRegionId| {
            design
                .dp_regions
                .record(r)
                .is_some_and(|rec| rec.kind == ArithKind::Add)
        };
        let (sites, skipped) = adder_sites(bit, &is_add);
        out.regions = (sites.len() + skipped.len()) as u64;
        out.sites = sites.len() as u64;
        for why in Skip::ALL {
            let n = skipped.iter().filter(|s| s.1 == why).count() as u64;
            if n > 0 {
                out.skipped.insert(why.name().to_owned(), n);
            }
        }
        if !skipped.is_empty() {
            let list: Vec<String> = out
                .skipped
                .iter()
                .map(|(k, v)| format!("{v} {k}"))
                .collect();
            ctx.env.emit(Diagnostic::new(
                SYN1402,
                format!(
                    "{} adder regions are left as lowered: {}",
                    skipped.len(),
                    list.join(", ")
                ),
            ));
        }
        let ctl = controls(&knobs, design, &sites, &skipped)?;
        let rec_width = |r: DpRegionId| design.dp_regions.record(r).map_or(0, |x| x.width);
        let skipped_reports: Vec<(DpRegionId, RegionReport)> = skipped
            .iter()
            .map(|&(r, why)| {
                (
                    r,
                    RegionReport {
                        region: region_name(design, r),
                        width: rec_width(r),
                        status: "skipped".to_owned(),
                        skip: Some(why.name().to_owned()),
                        base: None,
                        chosen: None,
                        candidates: Vec::new(),
                        operand_arrival: None,
                        result_required: None,
                    },
                )
            })
            .collect();
        if sites.is_empty() {
            out.report = skipped_reports.into_iter().map(|x| x.1).collect();
            metrics(ctx, &out);
            return Ok(out);
        }
        ctx.env
            .job
            .charge(u64::from(bit.node_count()).max(1).saturating_mul(2))?;
        let tk = TimingKnobs::from_values(&ctx.env.knobs)?;
        let wk = WireKnobs::from_values(&ctx.env.knobs)?;

        // The estimate: the trial map with the area-flow pass only, timed.
        let estimate = ctx.env.live.phase("estimate");
        let mut first = trial(ctx, an, bit, &lib, libs, &map_opts(&map, 0))?;
        let times = site_times(ctx, &mut first, &sites)?;
        an.discard(first.prov);
        drop(estimate);
        out.trials = 1;

        // The ranking: each candidate mapped as the flow maps and timed at the times.
        let rank = ctx.env.live.phase("rank");
        let opts = map_opts(&map, 2);
        let Some(truth) = Truth::new(libs, &lib, &opts, &tk, &wk, None) else {
            return Err(Diagnostic::new(
                SYN1406,
                "the usable library has no inverter to drive the candidate adders",
            ));
        };
        let cap = usize::try_from(knobs.max_candidates).unwrap_or(8);
        let archs: Vec<Vec<AdderArch>> = sites
            .iter()
            .enumerate()
            .map(|(k, s)| {
                if ctl.exclude.contains(&k) {
                    return Vec::new();
                }
                let mut v = AdderArch::datapath_candidates(s.live(), cap);
                if let Some(a) = ctl.force.get(&k)
                    && !v.contains(a)
                {
                    v.push(*a);
                }
                v
            })
            .collect();
        let tasks: Vec<(usize, AdderArch)> = archs
            .iter()
            .enumerate()
            .flat_map(|(k, v)| v.iter().map(move |a| (k, *a)))
            .collect();
        out.timed = tasks.len() as u64;
        let ranks = sc_kernel::try_map_costed(
            &tasks,
            |t| sites[t.0].a.len() as u64,
            |_, &(k, arch)| {
                let (s, t) = (&sites[k], &times[k]);
                let arrive = |l: Lit| t.arrive.get(&l.node().raw()).copied().unwrap_or(0);
                let spec = Spec {
                    a: &s.a,
                    b: &s.b,
                    cin: s.cin,
                    want: &s.want,
                    arrive: &arrive,
                    required: &t.required,
                    load: &t.load,
                };
                truth.rank(arch, &spec)
            },
        )?;
        drop(rank);
        // The choice of each region: the first of the candidates that none beats.
        let mut at = 0usize;
        // The architecture each region has now: the stored one, Brent-Kung of the lowering
        // for a region the step has not touched.
        let mut base: Vec<AdderArch> = Vec::with_capacity(sites.len());
        for s in &sites {
            let code = design.dp_regions.record(s.region).map_or(0, |r| r.arch);
            let Some(a) = AdderArch::from_code(code) else {
                return Err(Diagnostic::new(
                    SYN1407,
                    format!(
                        "region {} holds the architecture code {code}, which no adder has",
                        s.region.raw()
                    ),
                ));
            };
            base.push(a);
        }
        let mut chosen: Vec<AdderArch> = Vec::with_capacity(sites.len());
        let mut site_ranks: Vec<Vec<Option<(Fs, f64)>>> = Vec::with_capacity(sites.len());
        for (k, v) in archs.iter().enumerate() {
            let r = &ranks[at..at + v.len()];
            at += v.len();
            site_ranks.push(r.to_vec());
            if ctl.exclude.contains(&k) {
                chosen.push(base[k]);
                continue;
            }
            if let Some(&a) = ctl.force.get(&k) {
                chosen.push(a);
                continue;
            }
            let live: Vec<(usize, (Fs, f64))> = r
                .iter()
                .enumerate()
                .filter_map(|(k, x)| x.map(|x| (k, x)))
                .collect();
            let rs: Vec<(Fs, f64)> = live.iter().map(|x| x.1).collect();
            chosen.push(match pick(&rs) {
                Some(w) => v[live[w].0],
                None => base[k],
            });
        }
        let mut picks: Vec<Pick> = chosen
            .iter()
            .enumerate()
            .filter(|(k, a)| **a != base[*k])
            .map(|(site, &arch)| Pick { site, arch })
            .collect();
        let seed = ctx.env.rng(TaskKey(7)).next_u64();
        let self_check = sc_synth::self_check_on(&ctx.env.knobs)?;

        // The judgement: a second trial on the Bit IR with the choices made.
        let mut result: Option<BitIr> = None;
        let mut undone_sites: BTreeSet<usize> = BTreeSet::new();
        let mut rebuilt = sc_synth::datapath::Rebuilt::default();
        if !picks.is_empty() {
            let judge = ctx.env.live.phase("judge");
            let mut ir = bit.clone();
            rebuilt = rebuild(&mut ir, &sites, &picks, seed, self_check)?;
            let mut second = trial(ctx, an, &ir, &lib, libs, &map_opts(&map, 0))?;
            out.trials = 2;
            let mut undone: Vec<usize> = Vec::new();
            for (k, p) in picks.iter().enumerate() {
                if ctl.force.contains_key(&p.site) {
                    continue;
                }
                let s = &sites[p.site];
                let live = s.live();
                let slower = p.arch.graph(live).depth() > base[p.site].graph(live).depth();
                if !slower {
                    continue;
                }
                let Some(e) = second.nets.module(s.module) else {
                    continue;
                };
                // The result literals of the rebuilt region: the roles followed the replacement.
                let ports = ir.arith_ports(s.module, s.region);
                let results: Vec<Lit> = s
                    .want
                    .iter()
                    .filter_map(|w| {
                        let role = w.map_or(sc_db::Role::Cout, sc_db::Role::Sum);
                        ports.iter().find(|p| p.0 == role).map(|p| with_net(e, p.1))
                    })
                    .collect();
                let slack = second.prov.slack_in(e, &results, &ctx.env.job)?;
                if slack.iter().any(|&v| !v.is_nan() && v < 0.0) {
                    undone.push(k);
                }
            }
            drop(judge);
            an.discard(second.prov);
            out.undone = undone.len() as u64;
            undone_sites = undone.iter().map(|&k| picks[k].site).collect();
            if undone.is_empty() {
                result = Some(ir);
            } else {
                for &k in undone.iter().rev() {
                    picks.remove(k);
                }
                if !picks.is_empty() {
                    let _rebuild = ctx.env.live.phase("rebuild");
                    let mut ir = bit.clone();
                    rebuilt = rebuild(&mut ir, &sites, &picks, seed, self_check)?;
                    result = Some(ir);
                }
            }
        }
        out.chosen = picks.len() as u64;
        out.kept = (sites.len() - picks.len()) as u64;
        let mut final_arch: Vec<AdderArch> = base.clone();
        for p in &picks {
            final_arch[p.site] = p.arch;
        }
        for (s, a) in sites.iter().zip(&final_arch) {
            *out.by_family.entry(a.family(s.live())).or_insert(0) += 1;
        }
        let mut reports: Vec<(DpRegionId, RegionReport)> = skipped_reports;
        for (k, s) in sites.iter().enumerate() {
            let t = &times[k];
            let status = if ctl.exclude.contains(&k) {
                "excluded"
            } else if ctl.force.contains_key(&k) {
                "forced"
            } else if undone_sites.contains(&k) {
                "undone"
            } else if final_arch[k] != base[k] {
                "chosen"
            } else {
                "kept"
            };
            let arrive =
                s.a.iter()
                    .chain(&s.b)
                    .filter_map(|l| t.arrive.get(&l.node().raw()).copied());
            reports.push((
                s.region,
                RegionReport {
                    region: region_name(design, s.region),
                    width: rec_width(s.region),
                    status: status.to_owned(),
                    skip: None,
                    base: Some(base[k].name()),
                    chosen: Some(final_arch[k].name()),
                    candidates: archs[k]
                        .iter()
                        .zip(&site_ranks[k])
                        .map(|(a, r)| CandidateReport {
                            arch: a.name(),
                            slack_ps: r.map(|x| ps(x.0)),
                            area_um2: r.map(|x| x.1),
                        })
                        .collect(),
                    operand_arrival: profile(arrive),
                    result_required: profile(t.required.iter().copied().filter(|&r| r != FS_INF)),
                },
            ));
        }
        reports.sort_by_key(|x| x.0);
        out.report = reports.into_iter().map(|x| x.1).collect();
        if let Some(ir) = result {
            let _verify = ctx.env.live.phase("verify");
            let bad: Vec<Diagnostic> = if sc_synth::self_check_on(&ctx.env.knobs)? {
                sc_bit::verify_with(&ir, &design.dp_regions, design.libs.as_deref())
                    .diags
                    .into_iter()
                    .filter(|d| d.severity() == Severity::Error)
                    .collect()
            } else {
                Vec::new()
            };
            if !bad.is_empty() {
                let n = bad.len();
                for d in bad {
                    ctx.env.emit(d);
                }
                return Err(Diagnostic::new(
                    SYN0001,
                    format!("the result of pass synth.datapath fails the verifier with {n} errors"),
                ));
            }
            out.gates_made = rebuilt.made;
            out.gates_killed = rebuilt.killed;
            let mut t = ctx.db.begin();
            if let Err(e) = t.set_extension(Arc::new(ir)) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
            for p in &picks {
                if let Err(e) = t.set_dp_arch(sites[p.site].region, p.arch.code()) {
                    drop(t);
                    return Err(Diagnostic::from(e));
                }
            }
            let _ = t.commit("synth.datapath");
        }
        metrics(ctx, &out);
        Ok(out)
    }
}
