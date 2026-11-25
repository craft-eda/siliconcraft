//! `synth.datapath`: the architecture of every adder region, chosen from the times of a trial
//! map, before the map.
//!
//! The step runs on the flat Bit IR after `synth.logic_opt` and `io.read_sdc` and before
//! `synth.map`. The estimate (E3 of the design page) is a trial map of the Bit IR with the
//! area-flow pass only (no exact pass, no self-check), written into a fork of the database and
//! timed by the step model M1 of the flow with the SDC of the design and no wire: from it each adder region
//! reads the arrival at its operand role nets and the required time and load at its result role
//! nets. The ranking is the ground truth of `adder_truth.rs`: each candidate of
//! `AdderArch::pruned` is built alone, mapped as the flow maps and timed at those times. The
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

use std::collections::BTreeMap;
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::{Diagnostic, Severity};
use sc_api::knob::Knobs;
use sc_bit::{BIT, BitIr, Lit};
use sc_check::CheckKnobs;
use sc_core::id::{DpRegionId, InstId};
use sc_db::{ArithKind, LibSet};
use sc_kernel::{Ctx, TaskKey};
use sc_synth::adders::pick;
use sc_synth::codes::{SYN0001, SYN1402, SYN1403, SYN1404, SYN1406, SYN1407};
use sc_synth::datapath::{AdderSite, Pick, Skip, adder_sites, rebuild};
use sc_synth::prefix::AdderArch;
use sc_synth::timing::ModuleNets;
use sc_synth::{
    CostKind, DatapathKnobs, DontUse, FS_INF, Fs, LitNets, MapKnobs, MapOpts, MatchLib, SynthKnobs,
    fs_of_ps, map_design,
};
use sc_timing::{TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::adder_truth::{Spec, Truth};
use super::provider::NetlistTiming;
use super::rtl::contract;
use crate::builtin::fail;
use crate::registry::Registry;
use crate::timing::step_model::StepModel;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(DatapathCmd));
}

/// The error of the estimate in slack, in fs: the 95th percentile (nearest rank over 16 sites) of
/// `|(required - arrival)` of the estimate less the same of the final netlist`|` at the operands
/// and results of the 16 adder regions of `ibex.minimal` (period 13 ns) and `cvfpu.fp32_fma`
/// (28 ns) on sky130, both read with `StepModel::M1`, the final netlist being the chosen design
/// mapped with exact passes and remapped. The 16 values in ps: 50, 56, 60, 161, 259, 270, 426,
/// 696, 697, 770, 862, 936, 1039, 1157, 1287, 2231.
pub const ESTIMATE_ERROR_FS: Fs = 2_231_000;

/// The parameters of `synth.datapath`: none. The knobs `datapath`, `map`, `synth`, `timing`,
/// `wire` and `opt` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DatapathParams {}

/// The output of `synth.datapath`.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct Datapath {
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
}

struct DatapathCmd;

/// The times a region reads from a trial: arrivals of its operand nodes, required times and
/// loads of its outputs.
struct Times {
    arrive: BTreeMap<u32, Fs>,
    required: Vec<Fs>,
    load: Vec<f64>,
}

/// A trial map timed: the provider, its table and the netlist design.
struct Trial {
    prov: NetlistTiming,
    nets: LitNets,
    snap: sc_db::Snapshot,
}

/// The map options of the flow from the knobs, with `exact` exact passes.
#[allow(
    clippy::expect_used,
    reason = "the knob registry keeps map.cut_size in 2..=6, map.priority_cuts in 1..=64 and map.cost_model in its one_of list"
)]
fn map_opts(map: &MapKnobs, exact: u8) -> MapOpts {
    MapOpts {
        cut_size: u8::try_from(map.cut_size).expect("map.cut_size is in 2..=6"),
        priority_cuts: u16::try_from(map.priority_cuts).expect("map.priority_cuts is in 1..=64"),
        node_limit: sc_bit::MAX_NODES,
        multi_output: map.multi_output == "on",
        cost_model: CostKind::parse(&map.cost_model)
            .expect("the knob registry keeps map.cost_model in its one_of list"),
        scan: None,
        exact_passes: exact,
    }
}

/// Maps `bit` with `opts` into a fork of the database and times the netlist: the estimate.
fn trial(
    ctx: &mut Ctx,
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
    let snap = fork.snapshot();
    let nets = mapped.stats.lit_nets.clone();
    // The times are those of the step model of the flow (`StepModel::M1`: the delay of each arc
    // at its gain, a net above the gain target priced as an ideal buffer tree), not the tables
    // at the loads of a netlist that has no buffer trees and no sizing yet.
    let model = StepModel::M1;
    let prov = super::provider::build_provider(
        &mut ctx.env,
        &snap,
        mapped.stats.lit_nets,
        model.delay_mode(),
        model.wire(),
    )?;
    Ok(Trial { prov, nets, snap })
}

/// The literal of `l` or of its complement that has a net in `e`.
fn with_net(e: &ModuleNets, l: Lit) -> Lit {
    if e.net(l).is_some() { l } else { l.not() }
}

/// The times of every site from `trial`.
fn site_times(ctx: &Ctx, trial: &mut Trial, sites: &[AdderSite]) -> Result<Vec<Times>, Diagnostic> {
    // The cells of each region, from one pass over the gate rows of each module.
    let mut cells: BTreeMap<(u32, u32), Vec<InstId>> = BTreeMap::new();
    let mut modules: Vec<u32> = sites.iter().map(|s| s.module.raw()).collect();
    modules.dedup();
    for m in modules {
        let Some(e) = trial.nets.module(sc_bit::BModuleId::new(m)) else {
            continue;
        };
        for (_, i) in &e.gates {
            if let Some(r) = trial.snap.design.insts.dp_region_of(*i) {
                cells.entry((m, r.raw())).or_default().push(*i);
            }
        }
    }
    for v in cells.values_mut() {
        v.sort_unstable();
        v.dedup();
    }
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
        let gates = cells
            .get(&(s.module.raw(), s.region.raw()))
            .map_or(&[][..], Vec::as_slice);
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
                "datapath", "map", "synth", "check", "sat", "opt", "timing", "wire",
            ],
            &[],
        )
        .with_description(
            "Chooses the prefix architecture of every adder region of the Bit IR from the arrival times at its operands and the required times at its results, and rebuilds the region as that architecture. The step runs on the flat Bit IR after `synth.logic_opt` and `io.read_sdc` and before `synth.map`, and does nothing when `datapath.select` is off.\n\n\
            The estimate is a trial map of the whole Bit IR with the area-flow pass only (no exact pass, no check), timed with the step model of the flow (`StepModel::M1`, the one `opt.remap_timing` uses: the delay of each arc at its gain, an ideal buffer tree on a net above the gain target) with the constraints of the design and no wire; the tables at the real loads of a netlist with no buffer trees and no sizing read several ns too slow on the late paths. Each adder region reads from it the arrival at its operand role nets and the required time and load at its result role nets. Each candidate of the region, at most `datapath.max_candidates` of the catalogue of prefix graphs (the Pareto set by levels, fanout, tracks and cells, with the architecture the region has always in), is built alone, mapped as `synth.map` maps and timed by the netlist timer with those times at its operands and results. The best candidate is the one of least area that meets every required time, else the one with the best worst slack, ties by area and then by the order of the catalogue; a region without a constraint has the smallest candidate as its best. A region leaves the architecture it has (the architecture of least regret of its width, from the lowering) only when the best candidate beats it by more than the error of the estimate (`ESTIMATE_ERROR_FS`, the 95th percentile of the slack error of the estimate against the final netlist): a faster candidate by more than the error in slack, a smaller one that still meets by more than the error. Otherwise the region keeps it.\n\n\
            The regions are chosen against times that assume the others stay as they are, so a second trial map judges the choice: a region that moved to an architecture with more levels than the one it had and then misses a required time at its results goes back to its architecture. The regions that change are rebuilt in one batch: the new adders are built in the Bit IR with the region tag, each is compared with the region it replaces by simulation on the operand role nodes (all zeros, all ones, full propagate, a carry generated or killed at each bit, and random patterns; a difference is `SYN1401` and the design is as it was), the readers of the old results move to the new ones and the old gates are removed. A region whose boundary is not intact is left as lowered and counted by reason (`SYN1402`): the boundary check requires that every gate of the region reads only gates of the region, operand role nodes or constants, and that the logic outside reads only its sum and carry-out role nodes.\n\n\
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
command = "rtl.read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "synth.elaborate"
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
            "SYN0001", "SYN1401", "SYN1402", "SYN1403", "SYN1404", "SYN1405", "SYN1406", "SYN1407", "APP1450",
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
        if sites.is_empty() {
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
        let mut first = trial(ctx, bit, &lib, libs, &map_opts(&map, 0))?;
        let times = site_times(ctx, &mut first, &sites)?;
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
        // The architecture each region has now: the stored one (the lowering stores the
        // default of the width).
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
        // The candidates of a region: the pruned catalogue and the architecture it has now, which
        // the choice compares with.
        let archs: Vec<Vec<AdderArch>> = sites
            .iter()
            .enumerate()
            .map(|(k, s)| {
                let mut v = AdderArch::pruned(s.live(), cap);
                if !v.contains(&base[k]) {
                    v.push(base[k]);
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
        let mut chosen: Vec<AdderArch> = Vec::with_capacity(sites.len());
        for (k, v) in archs.iter().enumerate() {
            let r = &ranks[at..at + v.len()];
            at += v.len();
            let live: Vec<(usize, (Fs, f64))> = r
                .iter()
                .enumerate()
                .filter_map(|(k, x)| x.map(|x| (k, x)))
                .collect();
            let rs: Vec<(Fs, f64)> = live.iter().map(|x| x.1).collect();
            // A region leaves the architecture it has only when the estimate says so by more
            // than its own error ([`ESTIMATE_ERROR_FS`]): a faster candidate by more than the
            // error in slack over the one it has, a smaller candidate that still meets by more
            // than the error.
            let cur = v.iter().position(|a| *a == base[k]).and_then(|j| r[j]);
            chosen.push(match (pick(&rs), cur) {
                (Some(w), Some((sd, _))) if v[live[w].0] != base[k] => {
                    let sc = rs[w].0;
                    let gain = if sc > sd { sc.saturating_sub(sd) } else { sc };
                    if gain > ESTIMATE_ERROR_FS {
                        v[live[w].0]
                    } else {
                        base[k]
                    }
                }
                _ => base[k],
            });
        }
        let mut picks: Vec<Pick> = chosen
            .iter()
            .enumerate()
            .filter(|(k, a)| **a != base[*k])
            .map(|(site, &arch)| Pick { site, arch })
            .collect();
        let seed = ctx.env.rng(TaskKey(7)).next_u64();

        // The judgement: a second trial on the Bit IR with the choices made.
        let mut result: Option<BitIr> = None;
        let mut rebuilt = sc_synth::datapath::Rebuilt::default();
        if !picks.is_empty() {
            let judge = ctx.env.live.phase("judge");
            let mut ir = bit.clone();
            rebuilt = rebuild(&mut ir, &sites, &picks, seed)?;
            let mut second = trial(ctx, &ir, &lib, libs, &map_opts(&map, 0))?;
            out.trials = 2;
            let mut undone: Vec<usize> = Vec::new();
            for (k, p) in picks.iter().enumerate() {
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
            out.undone = undone.len() as u64;
            if undone.is_empty() {
                result = Some(ir);
            } else {
                for &k in undone.iter().rev() {
                    picks.remove(k);
                }
                if !picks.is_empty() {
                    let _rebuild = ctx.env.live.phase("rebuild");
                    let mut ir = bit.clone();
                    rebuilt = rebuild(&mut ir, &sites, &picks, seed)?;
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
        if let Some(ir) = result {
            let _verify = ctx.env.live.phase("verify");
            let verified = sc_bit::verify_with(&ir, &design.dp_regions, design.libs.as_deref());
            let bad: Vec<Diagnostic> = verified
                .diags
                .into_iter()
                .filter(|d| d.severity() == Severity::Error)
                .collect();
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
