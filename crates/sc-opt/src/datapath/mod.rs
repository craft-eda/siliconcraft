//! `datapath` as a pass of the runner on a [`BitSubject`]: the architecture of every adder
//! region, chosen from the times of a trial map, before the map.
//!
//! The pass reads the knobs `datapath.*`, `map.*`, `synth.*`, `timing.*` and `wire.*` from the
//! environment and the constraints (the SDC) from the database it borrows: each trial map is
//! written into a fork of that database and timed by the netlist timer, which is leased from
//! the analyses of the step ([`sc_timing::Timing`]) and dropped when its times
//! are read. The Bit IR and the region table are the subject: the pass rebuilds the regions that
//! change in `subject.ir` and sets their architecture in `subject.regions`; what the stage
//! commits (the Bit IR, the architecture codes) it reads from the pass.
//!
//! The check is exempt: [`sc_synth::datapath::rebuild`] compares each new adder with the region
//! it replaces by simulation and, where that differs, by proof when `run.self_check` is on, and
//! the runner verifies the Bit IR.
//!
//! Parallel: the candidates of all regions are one list of tasks by cost (`try_map_costed`);
//! the trial map and the timer build are parallel as they are in the stage `map`; the reads of the
//! times of the regions are serial (the timer view takes `&mut self`), one call for each region
//! sized by its own gates; the undo decision is one comparison per region; the rule for serial
//! adders in series is one serial walk over the cones in front of the regions that move (see
//! `serial_chains`). Memory: threads
//! times the largest candidate module, plus one netlist in a fork of the database while a trial
//! is timed.

mod profile;
pub mod tree;
mod trial;
pub mod truth;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs;
use craft_bit::{BIT, BitIr, Lit};
use craft_core::id::DpRegionId;
use craft_core::names::NameLookup as _;
use craft_db::{ArithKind, Db};
use craft_kernel::{Env, TaskKey, fail_in};
use craft_pass::{CheckKind, IrKind, NoCheck, Pass, PassMeta, run_pass};
use craft_sat::SatKnobs;
use sc_check::{CheckKnobs, CheckOpts};
use sc_synth::adders::pick;
use sc_synth::codes::{
    SYN1402, SYN1403, SYN1404, SYN1406, SYN1407, SYN1408, SYN1409, SYN1410, SYN1411, SYN1412,
};
use sc_synth::datapath::{
    AdderSite, Pick, RebuildFaults, SiteRules, Skip, Skipped, adder_sites_with, rebuild_with,
};
use sc_synth::prefix::{AdderArch, PrefixGraph};
use sc_synth::{BitSubject, DatapathKnobs, DontUse, FS_INF, Fs, MapKnobs, MatchLib, SynthKnobs};
use sc_timing::{TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::Serialize;

use self::trial::{Boundary, Times, site_times};
use self::truth::{Spec, Truth};
use crate::codes::{ADDER_PROFILE_TOO_WIDE, ADDER_SERIAL, ADDER_SERIAL_NO_PERIOD};
use crate::trial_map::{flow_map_opts, map_opts, trial, worst_and_period};

/// The output of the stage `datapath`.
#[derive(Debug, Default, Serialize, JsonSchema)]
#[schemars(rename = "Datapath")]
pub struct DatapathOut {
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
    /// The regions moved to a slower architecture by the ranking and put back by the judgement.
    pub undone: u64,
    /// The candidate adders mapped and timed (with the repeats, which are made once).
    pub timed: u64,
    /// The distinct candidates among them that were mapped and timed.
    pub distinct: u64,
    /// The regions left as lowered, by reason.
    pub skipped: BTreeMap<String, u64>,
    /// The sites with an operand position that has no role, read with a constant 0 there
    /// (`datapath.pruned_operands`).
    pub pruned_sites: u64,
    /// The sites that share gates with other adder regions: their gates read gates of those
    /// regions, or gates of those regions read theirs (`datapath.shared_gates`).
    pub shared_sites: u64,
    /// The regions of each architecture family after the step.
    pub by_family: BTreeMap<String, u64>,
    /// The gates the new adders hold.
    pub gates_made: u64,
    /// The gates of the old adders that were removed.
    pub gates_killed: u64,
    /// The outputs of rebuilt regions that the self-check did not decide (`SYN1414`; the metric
    /// `synth.datapath.check_open`).
    #[serde(skip)]
    pub check_open: u64,
    /// The trial maps made: 1 (the estimate), 0 without a site.
    pub trials: u64,
    /// The regions that took a candidate built for the arrival profile of their operands into
    /// the ranking (the regions that miss a required time with every candidate of the catalogue).
    pub profile_sites: u64,
    /// The ranks asked for graphs of arrival profiles: one for each region and graph, so a graph
    /// that regions with equal arrival levels share counts once for each of them.
    pub profile_graphs: u64,
    /// The regions that miss with every candidate of the catalogue and are too wide for a graph
    /// of their arrival profile (`OPT0155`).
    pub profile_too_wide: u64,
    /// The regions that hold the serial adder after the step by the ranking (`datapath.serial`;
    /// a forced or excluded region is not counted).
    pub serial_sites: u64,
    /// The regions whose choice with the serial adder among the candidates is the serial
    /// adder, which saves the area asked for and meets every required time, but keeps less
    /// than the slack asked for: in the ranking, by its slack in the trial map less the cost of
    /// the move, or behind the regions that move in front of it. They hold their choice among
    /// the other candidates.
    pub serial_held: u64,
    /// The regions whose choice with the serial adder among the candidates is the serial
    /// adder, which saves less than `datapath.serial_min_gain` of the area of their choice
    /// among the others: they hold that choice. The area is tested before the slack, so such
    /// a region is not counted in `serial_held`.
    pub serial_small: u64,
    /// The slack in ps that a region must keep with the serial adder (`datapath.serial_margin`
    /// of the longest clock period); `null` when the serial adder was not offered.
    pub serial_margin_ps: Option<f64>,
    /// One entry for each adder region, in region order: what the step read, timed and chose.
    pub report: Vec<RegionReport>,
    /// What the pass `tree_arrival` did before the choice (`datapath.tree`; left out when the
    /// pass was off). Its counts are also the metrics `synth.datapath.tree.*`.
    #[serde(skip_serializing_if = "tree::TreeOut::is_off")]
    pub tree: tree::TreeOut,
}

/// The least, the greatest and the spread of a set of times, in ps.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct Profile {
    /// The least time, in ps.
    pub min: f64,
    /// The greatest time, in ps.
    pub max: f64,
    /// The greatest minus the least, in ps.
    pub spread: f64,
}

/// One candidate architecture of a region as the ranking timed it.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct CandidateReport {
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
pub struct RegionReport {
    /// The name of the region record (module path and region name).
    pub region: String,
    /// The operand width.
    pub width: u32,
    /// `skipped`, `excluded`, `forced`, `chosen` (another architecture than it had), `undone`
    /// (put back by the judgement) or `kept`.
    pub status: String,
    /// The reason of a skipped region (the reasons of `SYN1402`).
    pub skip: Option<String>,
    /// What the reader found in a skipped region: the operand positions with a role, or the
    /// gates that break the boundary.
    pub skip_detail: Option<String>,
    /// The gates of the Bit IR that carry the tag of the region before the step (`null` for a
    /// skipped region whose roles do not read as an adder).
    pub gates: Option<u64>,
    /// The operand positions with no role, read as the constant 0.
    pub pruned_operands: u32,
    /// The gates of other adder regions that the gates of the region read.
    pub foreign_gates: u64,
    /// The gates of the region that gates of other adder regions read, with the gates below
    /// them.
    pub lent_gates: u64,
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
    /// The least slack at the result nets in the trial map, in ps, with the architecture the
    /// region had (`null` with no constraint or no net).
    pub slack_ps: Option<f64>,
    /// The graph of the candidate `profile`, for a region that has one.
    pub profile_graph: Option<GraphReport>,
}

/// The size of a prefix graph built for an arrival profile.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct GraphReport {
    /// The prefix cells of the graph.
    pub cells: u64,
    /// The levels of prefix cells on its longest path.
    pub levels: u32,
}

/// One rank asked of the ground truth: a site, the architecture and, for
/// [`AdderArch::Profile`], its graph.
type RankTask<'a> = (usize, AdderArch, Option<&'a PrefixGraph>);

/// The rank of one candidate: its worst slack (fs) and its mapped area (um2), `None` for a
/// candidate that cannot be built alone.
type Rank = Option<(Fs, f64)>;

/// The rank of each task (the worst slack at the times of its site and the mapped area; `None`
/// for a candidate that cannot be built alone), in task order, and the number of distinct ranks
/// that were mapped and timed.
fn rank_tasks(
    truth: &Truth<'_>,
    sites: &[AdderSite],
    times: &[Times],
    tasks: &[RankTask<'_>],
) -> Result<(Vec<Rank>, usize), Diagnostic> {
    let spec_of = |i: usize| {
        let (k, _, graph) = tasks[i];
        let (s, t) = (&sites[k], &times[k]);
        let arrive = move |l: Lit| t.arrive.get(&l.node().raw()).copied().unwrap_or(0);
        (s, t, arrive, graph)
    };
    // Regular designs repeat a region with the same operand times, so the ranks are made once
    // for each distinct (architecture, shape, times): the first task of each key runs, in
    // task order, and the rest take its result.
    let mut first: BTreeMap<truth::RankKey, usize> = BTreeMap::new();
    let mut run: Vec<usize> = Vec::new();
    let mut run_keys: Vec<truth::RankKey> = Vec::new();
    let mut of_task: Vec<usize> = Vec::with_capacity(tasks.len());
    for (i, &(_, arch, _)) in tasks.iter().enumerate() {
        let (s, t, arrive, graph) = spec_of(i);
        let key = Spec {
            a: &s.a,
            b: &s.b,
            cin: s.cin,
            want: &s.want,
            arrive: &arrive,
            required: &t.required,
            load: &t.load,
            graph,
        }
        .key(arch);
        let slot = match first.entry(key) {
            std::collections::btree_map::Entry::Occupied(o) => *o.get(),
            std::collections::btree_map::Entry::Vacant(v) => {
                run.push(i);
                run_keys.push(v.key().clone());
                *v.insert(run.len() - 1)
            }
        };
        of_task.push(slot);
    }
    // The map of a candidate depends on its architecture, shape and outputs only (not on the
    // times), and the ranks of a regular design have few of them (tens of structures for
    // thousands of ranks). The ranks are grouped by structure and each group is cut into
    // chunks of at most `RANKS_PER_MAP`: one task maps its structure once, times its ranks in
    // order on forks of the map and drops it. A map costs about two timer builds (the
    // profile of the step: the map 46 percent and the timer 24 percent of a rank of one map
    // and one timer), so a chunk of 16 spends about 11 percent of its time on the map, and
    // the maps of the step are 1/16 of the ranks, not as many as the ranks. Memory is the
    // threads times one mapped adder (plus the timer of the rank being timed), whatever the
    // number of structures, and the chunks are in the order of their first rank. The result
    // of a rank does not depend on the chunking, the thread count or the cache. An error of
    // the step is the first error of the first chunk that fails, which is the first of the
    // input only when the chunks that precede it in the order of their first rank do not
    // fail.
    let mut by_struct: BTreeMap<&truth::StructKey, Vec<usize>> = BTreeMap::new();
    for (r, key) in run_keys.iter().enumerate() {
        by_struct.entry(key.structure()).or_default().push(r);
    }
    let mut chunks: Vec<Vec<usize>> = by_struct
        .into_values()
        .flat_map(|v| {
            v.chunks(RANKS_PER_MAP)
                .map(<[usize]>::to_vec)
                .collect::<Vec<_>>()
        })
        .collect();
    chunks.sort_unstable_by_key(|c| c[0]);
    let chunk_ranks = craft_kernel::try_map_costed(
        &chunks,
        |c| (sites[tasks[run[c[0]]].0].a.len() * (2 + c.len())) as u64,
        |_, c| {
            let i = run[c[0]];
            let (s, t, arrive, graph) = spec_of(i);
            let Some(mapped) = truth.map(
                tasks[i].1,
                &Spec {
                    a: &s.a,
                    b: &s.b,
                    cin: s.cin,
                    want: &s.want,
                    arrive: &arrive,
                    required: &t.required,
                    load: &t.load,
                    graph,
                },
            )?
            else {
                return Ok(vec![None; c.len()]);
            };
            c.iter()
                .map(|&r| {
                    let i = run[r];
                    let (s, t, arrive, graph) = spec_of(i);
                    truth
                        .time(
                            tasks[i].1,
                            &mapped,
                            &Spec {
                                a: &s.a,
                                b: &s.b,
                                cin: s.cin,
                                want: &s.want,
                                arrive: &arrive,
                                required: &t.required,
                                load: &t.load,
                                graph,
                            },
                        )
                        .map(Some)
                })
                .collect::<Result<Vec<_>, Diagnostic>>()
        },
    )?;
    let mut done: Vec<Option<(Fs, f64)>> = vec![None; run.len()];
    for (c, ranks) in chunks.iter().zip(chunk_ranks) {
        for (&r, rank) in c.iter().zip(ranks) {
            done[r] = rank;
        }
    }
    Ok((of_task.iter().map(|&s| done[s]).collect(), run.len()))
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
pub(super) fn region_name(d: &craft_db::Design, r: DpRegionId) -> String {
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
    design: &craft_db::Design,
    sites: &[AdderSite],
    skipped: &[Skipped],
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
        .map(|s| (region_name(design, s.region), s.why))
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

/// The most ranks of one structure that one task times after mapping it once (see the rank).
const RANKS_PER_MAP: usize = 16;

/// The architectures ranked for one region: the catalogue list of its width, the forced
/// architecture when there is one, else the architecture the region has now, so a region moves
/// only to an adder that beats the one it has under the same times. The ripple adder is not
/// added here (the serial rule adds it, see [`with_serial`]), and neither is the graph of an
/// arrival profile that a region holds: the record keeps its code and not the graph, so it
/// cannot be built again to be timed.
fn candidates_of(
    mut list: Vec<AdderArch>,
    base: AdderArch,
    force: Option<AdderArch>,
) -> Vec<AdderArch> {
    match force {
        Some(a) => {
            if !list.contains(&a) {
                list.push(a);
            }
        }
        None => {
            // First, so a tie in the rule keeps the architecture the region has.
            if base != AdderArch::Ripple && base != AdderArch::Profile && !list.contains(&base) {
                list.insert(0, base);
            }
        }
    }
    list
}

/// Whether the serial graph of `live` positions is the graph of no candidate of `list` (at a
/// small width it is the Brent-Kung graph). Asked once for each width, with the candidate list.
fn serial_is_distinct(list: &[AdderArch], live: usize) -> bool {
    let serial = AdderArch::Ripple.graph(live).signature();
    !list
        .iter()
        .any(|a| *a != AdderArch::Profile && a.graph(live).signature() == serial)
}

/// The serial adder after the candidates `list` of a region, unless the list has it. After
/// them, so a prefix adder of the same area stays.
fn with_serial(mut list: Vec<AdderArch>) -> Vec<AdderArch> {
    if !list.contains(&AdderArch::Ripple) {
        list.push(AdderArch::Ripple);
    }
    list
}

/// The slack a region must keep with the serial adder, in fs: `margin` (a share) of the longest
/// clock period `period_ps`. `None` with no period.
fn serial_floor(period_ps: Option<f64>, margin: f64) -> Option<Fs> {
    let p = period_ps.filter(|p| p.is_finite() && *p > 0.0)?;
    sc_synth::fs_of_ps(p * margin)
}

/// One region that moves to another architecture, as the rule for serial adders in series
/// reads it.
#[derive(Clone, Copy, Debug)]
struct Mover {
    /// The site.
    site: usize,
    /// Whether the move is to the serial adder by the choice, so the rule may refuse it. A
    /// forced region and a region that moves to another candidate only cost.
    serial: bool,
    /// The slack the region keeps with the serial adder, in fs ([`serial_keeps`]).
    keeps: Fs,
    /// What the move costs, in fs ([`move_cost`]).
    cost: Fs,
    /// What the region costs when the rule refuses the serial adder: the cost of its choice
    /// among the other candidates.
    back_cost: Fs,
}

/// The cost of a move that has no rank to take it from, and of a chain through a loop of
/// gates: more than any slack. A region behind it never takes the serial adder.
const COST_UNKNOWN: Fs = FS_INF / 4;

/// The sum of two costs; unknown when one is.
fn add_cost(a: Fs, b: Fs) -> Fs {
    if a >= COST_UNKNOWN || b >= COST_UNKNOWN {
        COST_UNKNOWN
    } else {
        a + b
    }
}

/// What the move of a region from the rank `base` to the rank `to` costs, in fs: the worst
/// slack of the first minus that of the second, both timed alone at the same boundary times; 0
/// when the new architecture ranks no worse; [`COST_UNKNOWN`] when one of the two has no rank.
fn move_cost(base: Option<(Fs, f64)>, to: Option<(Fs, f64)>) -> Fs {
    match (base, to) {
        (Some(b), Some(t)) => b.0.saturating_sub(t.0).max(0),
        _ => COST_UNKNOWN,
    }
}

/// The regions whose move to the serial adder is refused because the regions that move in
/// front of them use their slack. Each region is ranked against times that assume the others
/// stay as they are, and a path through two regions that get slower pays for both. A region
/// keeps the serial adder only when what it keeps, less the cost of the costliest chain of
/// movers in front of its operands, is at least `floor` (a chain is a combinational path in
/// the module of the region; a register, a cell, an instance or a port ends it). The regions
/// are decided from the inputs on: a refused region then costs what its other choice costs.
/// The charge of a mover is the loss of its worst result, which bounds the loss of the result
/// that feeds the next region only when that result is no earlier than the worst one.
///
/// One walk over the cones in front of the operands of the movers, each node once: the memo
/// is sized by those cones, not by the design. It is serial: the walk is a part of one pass
/// over the gates, which the trial map of the same step has just made over all of them, and a
/// chain may run through any gate of a module, so the cones of two regions are not
/// independent units. `craft_bit::order::post_order` is not used: it orders a whole module with
/// marks sized by it, and this walk stops at the results of a mover. A loop of gates, or a
/// region whose results reach its own operands, has an unknown cost where it closes.
fn serial_chains(bit: &BitIr, sites: &[AdderSite], movers: &[Mover], floor: Fs) -> BTreeSet<usize> {
    if movers.len() < 2 || !movers.iter().any(|m| m.serial) {
        return BTreeSet::new();
    }
    let mut out_of: BTreeMap<u32, usize> = BTreeMap::new();
    for (i, p) in movers.iter().enumerate() {
        for l in &sites[p.site].outs {
            out_of.insert(l.node().raw(), i);
        }
    }
    let mut walk = ChainWalk {
        bit,
        sites,
        movers,
        floor,
        out_of,
        front: BTreeMap::new(),
        up: vec![Up::New; movers.len()],
        back: BTreeSet::new(),
        stack: Vec::new(),
    };
    for start in 0..movers.len() {
        walk.stack.push(Frame::Mover(start));
        while let Some(top) = walk.stack.last() {
            match *top {
                Frame::Mover(i) => walk.mover(i),
                Frame::Node(n) => walk.node(n),
            }
        }
    }
    walk.back
}

/// One entry of the stack of [`serial_chains`].
#[derive(Clone, Copy)]
enum Frame {
    /// A node whose cost in front is asked for.
    Node(u32),
    /// A mover to decide.
    Mover(usize),
}

/// What the walk knows of the cost in front of the operands of a mover.
#[derive(Clone, Copy)]
enum Up {
    /// Not reached yet.
    New,
    /// The walk is below it.
    Open,
    /// Decided.
    Done(Fs),
}

/// The state of the walk of [`serial_chains`].
struct ChainWalk<'a> {
    bit: &'a BitIr,
    sites: &'a [AdderSite],
    movers: &'a [Mover],
    floor: Fs,
    /// The mover of each result node.
    out_of: BTreeMap<u32, usize>,
    /// The cost in front of a node; `None` while the walk is below it, which a read from
    /// below takes as unknown (a loop).
    front: BTreeMap<u32, Option<Fs>>,
    /// The state of each mover.
    up: Vec<Up>,
    /// The sites refused.
    back: BTreeSet<usize>,
    stack: Vec<Frame>,
}

impl ChainWalk<'_> {
    /// The greatest cost in front of `nodes`, all of them reached: an open one is a loop.
    fn worst(&self, nodes: &[u32]) -> Fs {
        nodes
            .iter()
            .filter_map(|n| self.front.get(n).map(|c| c.unwrap_or(COST_UNKNOWN)))
            .max()
            .unwrap_or(0)
    }

    /// Pushes the nodes of `nodes` the walk has not reached; whether there was one.
    fn ask(&mut self, nodes: &[u32]) -> bool {
        let before = self.stack.len();
        self.stack.extend(
            nodes
                .iter()
                .copied()
                .filter(|n| !self.front.contains_key(n))
                .map(Frame::Node),
        );
        self.stack.len() > before
    }

    /// The top frame is mover `i`: asks for its operands, or decides it and pops.
    fn mover(&mut self, i: usize) {
        if matches!(self.up[i], Up::Done(_)) {
            self.stack.pop();
            return;
        }
        self.up[i] = Up::Open;
        let s = &self.sites[self.movers[i].site];
        let ops: Vec<u32> =
            s.a.iter()
                .chain(&s.b)
                .chain(std::iter::once(&s.cin))
                .map(|l| l.node().raw())
                .filter(|n| *n != 0)
                .collect();
        if self.ask(&ops) {
            return;
        }
        let u = self.worst(&ops);
        let m = &self.movers[i];
        if m.serial && u > 0 && (u >= COST_UNKNOWN || m.keeps.saturating_sub(u) < self.floor) {
            self.back.insert(m.site);
        }
        self.up[i] = Up::Done(u);
        self.stack.pop();
    }

    /// The top frame is node `n`: asks for what is in front of it, or sets its cost and pops.
    fn node(&mut self, n: u32) {
        if self.front.get(&n).is_some_and(Option::is_some) {
            self.stack.pop();
            return;
        }
        if let Some(&i) = self.out_of.get(&n) {
            let cost = match self.up[i] {
                Up::New => {
                    self.stack.push(Frame::Mover(i));
                    return;
                }
                // The walk is below this mover: its results reach its operands.
                Up::Open => COST_UNKNOWN,
                Up::Done(u) => {
                    let m = &self.movers[i];
                    add_cost(
                        u,
                        if self.back.contains(&m.site) {
                            m.back_cost
                        } else {
                            m.cost
                        },
                    )
                }
            };
            self.front.insert(n, Some(cost));
            self.stack.pop();
            return;
        }
        let id = craft_bit::NodeId::new(n);
        if !matches!(
            self.bit.node_kind(id),
            craft_bit::NodeKind::And | craft_bit::NodeKind::Xor
        ) {
            self.front.insert(n, Some(0));
            self.stack.pop();
            return;
        }
        let ins: Vec<u32> = self
            .bit
            .fanins(id)
            .iter()
            .map(|l| l.node().raw())
            .filter(|m| *m != 0)
            .collect();
        self.front.entry(n).or_insert(None);
        if self.ask(&ins) {
            return;
        }
        let c = self.worst(&ins);
        self.front.insert(n, Some(c));
        self.stack.pop();
    }
}

/// Whether the serial adder of area `serial` saves at least the share `min_gain` of the area
/// `other` of the choice among the other candidates.
fn serial_saves(serial: f64, other: f64, min_gain: f64) -> bool {
    serial <= other * (1.0 - min_gain)
}

/// The slack a region keeps with the serial adder, in fs: the lower of its rank `serial` and of
/// its slack in the estimate `slack_ps` less the cost of the move `cost` (the two quantities of
/// the judgement, see [`misses`]); the rank alone when the estimate has no slack for the region
/// or the cost is unknown. `judged` off reads the rank alone (a test fault).
fn serial_keeps(serial: (Fs, f64), cost: Fs, slack_ps: f64, judged: bool) -> Fs {
    let after = Some(cost)
        .filter(|c| judged && *c < COST_UNKNOWN && slack_ps.is_finite())
        .and_then(|c| sc_synth::fs_of_ps(slack_ps).map(|e| e.saturating_sub(c)));
    after.map_or(serial.0, |a| a.min(serial.0))
}

/// Whether a region that moved to a slower adder misses a required time. `slack_ps` is the
/// least slack at its results in the estimate, with the architecture it has; `base` and `pick`
/// are the ranks of that architecture and of the new one, timed alone at the same boundary
/// times, so the slack after the move is `slack_ps` plus their difference. A region with no
/// constraint, or one of the two not ranked, or a pick that ranks no worse than the base, is not
/// put back.
fn misses(slack_ps: f64, base: Option<(Fs, f64)>, pick: Option<(Fs, f64)>) -> bool {
    let (Some(b), Some(p)) = (base, pick) else {
        return false;
    };
    if !slack_ps.is_finite() || b.0 == FS_INF || p.0 == FS_INF {
        return false;
    }
    // A pick the ranking finds no slower than the architecture the region has is no loss.
    p.0 < b.0 && slack_ps + ps(p.0 - b.0) < 0.0
}

/// Puts back each pick that moved a region to an adder with more levels than it had and then
/// misses a required time (see [`misses`]); a forced region stays. Returns the sites put back.
fn judge_picks(
    picks: &mut Vec<Pick>,
    sites: &[AdderSite],
    base: &[AdderArch],
    archs: &[Vec<AdderArch>],
    ranks: &[Vec<Option<(Fs, f64)>>],
    times: &[Times],
    ctl: &Controls,
) -> BTreeSet<usize> {
    let rank_of = |k: usize, a: AdderArch| -> Option<(Fs, f64)> {
        let at = archs[k].iter().position(|x| *x == a)?;
        ranks[k][at]
    };
    let mut undone: BTreeSet<usize> = BTreeSet::new();
    picks.retain(|p| {
        let live = sites[p.site].live();
        // A region that holds a graph of an arrival profile has no architecture to compare
        // levels with: it has no rank either, so it is never put back.
        let slower = base[p.site] != AdderArch::Profile
            && p.graph
                .as_ref()
                .map_or_else(|| p.arch.graph(live).depth(), |g| g.depth())
                > base[p.site].graph(live).depth();
        let back = slower
            && !ctl.force.contains_key(&p.site)
            && misses(
                times[p.site].slack_ps,
                rank_of(p.site, base[p.site]),
                rank_of(p.site, p.arch),
            );
        if back {
            undone.insert(p.site);
        }
        !back
    });
    undone
}

/// The choice of the architecture of every adder region.
pub struct Datapath<'a> {
    /// The database of the design, borrowed for the run: the trial maps are written into forks
    /// of it, so the constraints and the library of the design are the ones of the step.
    db: &'a Db,
    /// What the last run did, for the stage to report.
    pub out: DatapathOut,
    /// The regions whose architecture changed, with the architecture code, in region order of
    /// the choice; the stage commits them with the Bit IR.
    pub picks: Vec<(DpRegionId, u32)>,
    /// True when the last run rebuilt at least one region: the Bit IR of the subject differs.
    pub rebuilt: bool,
}

impl<'a> Datapath<'a> {
    /// A pass that reads the constraints of `db`.
    pub fn new(db: &'a Db) -> Self {
        Datapath {
            db,
            out: DatapathOut::default(),
            picks: Vec::new(),
            rebuilt: false,
        }
    }

    /// The description of the pass. Its check is exempt: the rebuild compares each new adder
    /// with its region, and the runner verifies the Bit IR.
    pub const META: PassMeta = PassMeta::new(
        "datapath",
        "Choose the architecture of every adder region from the times of a trial map",
        IrKind::Bit,
    )
    .with_parts(
        &[Fact::Bit, Fact::Library, Fact::Constraints],
        &[Fact::Bit, Fact::Datapath],
    )
    .with_knobs(&[
        "datapath",
        "map",
        "synth",
        "run.self_check",
        "check",
        "sat",
        "opt",
        "timing",
        "wire",
    ])
    .with_codes(&[
        "SYN0001", "SYN1401", "SYN1402", "SYN1403", "SYN1404", "SYN1405", "SYN1406", "SYN1407",
        "SYN1408", "SYN1409", "SYN1410", "SYN1411", "SYN1412", "SYN1413", "SYN1414", "APP1450", "OPT0154",
        "OPT0155", "OPT0235", "OPT0236", "OPT0237", "OPT0289", "OPT0290", "TIM0828",
    ])
    .with_phases(&["estimate", "rank", "profile", "judge", "rebuild"])
    .with_facts(
        &[Fact::Bit, Fact::Library, Fact::Constraints],
        &[Fact::Datapath],
        &[Fact::Netlist],
    )
    .with_check(CheckKind::Exempt {
        reason: "the rebuild compares each new adder with the region it replaces by simulation and proof, and the runner verifies the Bit IR",
    });
}

impl Pass<BitSubject> for Datapath<'_> {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = DatapathOut::default();
        self.picks.clear();
        self.rebuilt = false;
        let mut an = craft_kernel::take(env);
        let r = self.select(subject, env, &mut an);
        craft_kernel::put_back(env, an, r)
    }
}

impl Datapath<'_> {
    /// The estimate, the ranking, the judgement and the rebuild, on the analyses of the session:
    /// the timer view of each trial map is leased from them and dropped when its times are read.
    #[allow(
        clippy::too_many_lines,
        clippy::too_many_arguments,
        reason = "one pass: knobs, estimate, rank, judge, rebuild"
    )]
    fn select(
        &mut self,
        subject: &mut BitSubject,
        env: &mut Env,
        an: &mut craft_kernel::Analyses,
    ) -> Result<(), Diagnostic> {
        env.job.check()?;
        // The faults of the tests are read once, on the thread of the caller.
        let faults = profile::Faults::current();
        let knobs = DatapathKnobs::from_values(&env.knobs)?;
        let mut out = DatapathOut {
            enabled: knobs.select,
            ..DatapathOut::default()
        };
        let map = MapKnobs::from_values(&env.knobs)?;
        SynthKnobs::from_values(&env.knobs)?;
        let check = CheckKnobs::from_values(&env.knobs)?;
        let sat = SatKnobs::from_values(&env.knobs)?;
        let dont_use = match DontUse::from_knobs(&env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail_in(env, diags, "reading synth.dont_use")),
        };
        let snap = self.db.snapshot();
        let design = &snap.design;
        let bit = &subject.ir;
        let Some(libs) = subject.libs.as_deref() else {
            return Err(Diagnostic::new(
                SYN1404,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let lib = match MatchLib::new(libs, &dont_use) {
            Ok(l) => l,
            Err(diags) => return Err(fail_in(env, diags, "reading the usable library")),
        };
        let is_add = |r: DpRegionId| is_adder(&design.dp_regions, r);
        let rules = SiteRules {
            pruned_operands: knobs.pruned_operands,
            pruned_packed: faults.pruned_packed,
            shared_gates: knobs.shared_gates,
        };
        let (sites, skipped) = adder_sites_with(bit, &is_add, rules);
        out.pruned_sites = sites.iter().filter(|s| s.pruned > 0).count() as u64;
        out.shared_sites = sites
            .iter()
            .filter(|s| s.lent > 0 || !s.foreign.is_empty())
            .count() as u64;
        out.regions = (sites.len() + skipped.len()) as u64;
        out.sites = sites.len() as u64;
        for why in Skip::ALL {
            let n = skipped.iter().filter(|s| s.why == why).count() as u64;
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
            env.emit(Diagnostic::new(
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
            .map(|s| {
                let r = s.region;
                (
                    r,
                    RegionReport {
                        region: region_name(design, r),
                        width: rec_width(r),
                        status: "skipped".to_owned(),
                        skip: Some(s.why.name().to_owned()),
                        skip_detail: Some(s.detail.clone()),
                        gates: (s.gates > 0 || s.why == Skip::NoGates).then_some(s.gates),
                        pruned_operands: 0,
                        foreign_gates: 0,
                        lent_gates: 0,
                        base: None,
                        chosen: None,
                        candidates: Vec::new(),
                        operand_arrival: None,
                        result_required: None,
                        slack_ps: None,
                        profile_graph: None,
                    },
                )
            })
            .collect();
        if sites.is_empty() {
            out.report = skipped_reports.into_iter().map(|x| x.1).collect();
            self.out = out;
            return Ok(());
        }
        let tk = TimingKnobs::from_values(&env.knobs)?;
        let wk = WireKnobs::from_values(&env.knobs)?;

        // The estimate: the trial map with the area-flow pass only, timed.
        let estimate = env.live.phase("estimate");
        let mut first = trial(env, self.db, an, bit, &lib, libs, &map_opts(&map, 0))?;
        let bounds: Vec<Boundary> = sites.iter().map(Boundary::of_adder).collect();
        let times = site_times(env, &mut first, &bounds)?;
        // The margin of the serial adder is a share of the longest clock period, read from the
        // timer of the estimate before it goes. With no period there is no margin, and the
        // serial adder is not offered.
        let period_ps = if knobs.serial {
            worst_and_period(env, &mut first)?.1
        } else {
            None
        };
        // The netlist of the estimate and its timer go before the ranking: nothing reads them
        // again, and the rank (and a rebuilt copy of the Bit IR) need the memory.
        first.discard(an);
        drop(estimate);
        out.trials = 1;

        // The ranking: each candidate mapped as the flow maps and timed at the times.
        let rank = env.live.phase("rank");
        let opts = flow_map_opts(&map);
        let Some(mut truth) = Truth::new(libs, &lib, &opts, &tk, &wk, None) else {
            return Err(Diagnostic::new(
                SYN1406,
                "the usable library has no inverter to drive the candidate adders",
            ));
        };
        // The library is packed once, before the parallel ranks, and every timer of them shares it.
        truth.prepare()?;
        // The architecture each region has now: the stored one, the canonical adder of the lowering
        // for a region the step has not touched.
        let mut base: Vec<AdderArch> = Vec::with_capacity(sites.len());
        for s in &sites {
            let code = design
                .dp_regions
                .record(s.region)
                .map_or(AdderArch::CANONICAL.code(), |r| r.arch);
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
        let cap = usize::try_from(knobs.max_candidates).unwrap_or(8);
        // The candidates of a width are made once for the step, not once for each region of
        // that width: one task for each distinct width, kept by width.
        let mut widths: Vec<usize> = sites
            .iter()
            .enumerate()
            .filter(|(k, _)| !ctl.exclude.contains(k))
            .map(|(_, s)| s.live())
            .collect();
        widths.sort_unstable();
        widths.dedup();
        let lists = craft_kernel::try_map(&widths, |_, &w| {
            let list = AdderArch::datapath_candidates(w, cap, knobs.corners && !faults.no_corners);
            // Whether the serial graph of this width is a candidate of its own.
            let distinct = knobs.serial && serial_is_distinct(&list, w);
            Ok((list, distinct))
        })?;
        let by_width: BTreeMap<usize, (Vec<AdderArch>, bool)> =
            widths.into_iter().zip(lists).collect();
        let serial_floor: Option<Fs> = if !knobs.serial || faults.no_serial {
            None
        } else {
            let floor = serial_floor(
                period_ps,
                if faults.serial_no_margin {
                    0.0
                } else {
                    knobs.serial_margin
                },
            );
            if floor.is_none() {
                env.emit(Diagnostic::new(
                    ADDER_SERIAL_NO_PERIOD,
                    "the constraints have no clock period, so the serial adder has no margin and is no candidate of the adder regions",
                ));
            }
            floor.or(faults.serial_without_period.then_some(0))
        };
        out.serial_margin_ps = serial_floor.map(ps);
        let archs: Vec<Vec<AdderArch>> = sites
            .iter()
            .enumerate()
            .map(|(k, s)| {
                if ctl.exclude.contains(&k) {
                    return Vec::new();
                }
                let force = ctl.force.get(&k).copied();
                let (list, distinct) = by_width.get(&s.live()).cloned().unwrap_or_default();
                let list = candidates_of(list, base[k], force);
                if serial_floor.is_some() && force.is_none() && distinct {
                    with_serial(list)
                } else {
                    list
                }
            })
            .collect();
        let tasks: Vec<RankTask<'_>> = archs
            .iter()
            .enumerate()
            .flat_map(|(k, v)| v.iter().map(move |a| (k, *a, None)))
            .collect();
        out.timed = tasks.len() as u64;
        let (ranks, distinct) = rank_tasks(&truth, &sites, &times, &tasks)?;
        out.distinct = distinct as u64;
        drop(rank);
        let mut site_ranks: Vec<Vec<Option<(Fs, f64)>>> = Vec::with_capacity(sites.len());
        let mut at = 0usize;
        for v in &archs {
            site_ranks.push(ranks[at..at + v.len()].to_vec());
            at += v.len();
        }
        // The graphs of the arrival profile, for the regions that miss with every candidate of
        // the catalogue: the best of them joins the candidates of its region as `profile`.
        let mut archs = archs;
        let mut graphs: Vec<Option<Arc<PrefixGraph>>> = vec![None; sites.len()];
        if knobs.profile {
            let _profile = env.live.phase("profile");
            let max_width = usize::try_from(knobs.profile_max_width).unwrap_or(usize::MAX);
            let missing: Vec<usize> = (0..sites.len())
                .filter(|&k| {
                    !ctl.exclude.contains(&k)
                        && !ctl.force.contains_key(&k)
                        && sites[k].live() >= profile::MIN_POSITIONS
                        && (faults.for_met || profile::misses(&site_ranks[k]))
                })
                .collect();
            let (wanted, wide): (Vec<usize>, Vec<usize>) = missing
                .into_iter()
                .partition(|&k| faults.any_width || sites[k].live() <= max_width);
            if let Some(&k) = wide.first() {
                // More than `datapath.profile_max_width` positions: the search grows faster
                // than the width, so the region keeps the candidates of the catalogue.
                out.profile_too_wide = wide.len() as u64;
                env.emit(Diagnostic::new(
                    ADDER_PROFILE_TOO_WIDE,
                    format!(
                        "{} adder regions miss a required time with every candidate and are too wide for a graph of their arrival profile (more than {} positions); the first is {} with {} positions",
                        wide.len(),
                        max_width,
                        region_name(design, sites[k].region),
                        sites[k].live()
                    ),
                ));
            }
            let made = profile::graphs(
                env,
                (libs, &lib, &opts, &tk),
                &sites,
                &times,
                &wanted,
                faults,
            )?;
            let tasks: Vec<RankTask<'_>> = wanted
                .iter()
                .zip(&made.of_site)
                .flat_map(|(&k, &set)| {
                    made.sets[set]
                        .iter()
                        .map(move |g| (k, AdderArch::Profile, Some(g.as_ref())))
                })
                .collect();
            let (ranks, distinct) = rank_tasks(&truth, &sites, &times, &tasks)?;
            out.timed += tasks.len() as u64;
            out.distinct += distinct as u64;
            out.profile_graphs = tasks.len() as u64;
            let mut at = 0usize;
            for (&k, &set) in wanted.iter().zip(&made.of_site) {
                let n = made.sets[set].len();
                let live: Vec<(usize, (Fs, f64))> = ranks[at..at + n]
                    .iter()
                    .enumerate()
                    .filter_map(|(g, x)| x.map(|x| (g, x)))
                    .collect();
                at += n;
                let rs: Vec<(Fs, f64)> = live.iter().map(|x| x.1).collect();
                if let Some(w) = pick(&rs) {
                    graphs[k] = Some(Arc::clone(&made.sets[set][live[w].0]));
                    archs[k].push(AdderArch::Profile);
                    site_ranks[k].push(Some(rs[w]));
                    out.profile_sites += 1;
                }
            }
        }
        // The choice and the judgement are one phase: the conditions of the serial adder read
        // the quantities of the judgement, and the walk of the chain rule is timed with it.
        let judge = env.live.phase("judge");
        // The choice of each region: the first of the candidates that none beats. The serial
        // adder competes only where the region keeps the slack asked for with it; a region
        // where it would be the choice with less is held and chooses among the others.
        let rank_at = |k: usize, a: AdderArch| -> Option<(Fs, f64)> {
            archs[k]
                .iter()
                .position(|x| *x == a)
                .and_then(|at| site_ranks[k][at])
        };
        let choose = |k: usize, serial: bool| -> Option<AdderArch> {
            let live: Vec<(AdderArch, (Fs, f64))> = archs[k]
                .iter()
                .zip(&site_ranks[k])
                .filter(|(a, _)| serial || **a != AdderArch::Ripple)
                .filter_map(|(a, x)| x.map(|x| (*a, x)))
                .collect();
            let rs: Vec<(Fs, f64)> = live.iter().map(|x| x.1).collect();
            pick(&rs).map(|w| live[w].0)
        };
        // The architecture of each region with the serial adder not offered: the forced one,
        // the one it has when excluded, else the choice among the other candidates.
        let plain: Vec<AdderArch> = (0..sites.len())
            .map(|k| {
                if ctl.exclude.contains(&k) {
                    base[k]
                } else if let Some(&a) = ctl.force.get(&k) {
                    a
                } else {
                    choose(k, false).unwrap_or(base[k])
                }
            })
            .collect();
        let cost_to = |k: usize, a: AdderArch| -> Fs {
            if a == base[k] {
                0
            } else {
                move_cost(rank_at(k, base[k]), rank_at(k, a))
            }
        };
        // The regions that take the serial adder by the choice, and what they keep.
        let mut movers: Vec<Mover> = Vec::new();
        let mut held: BTreeSet<usize> = BTreeSet::new();
        let mut small = 0u64;
        if let Some(floor) = serial_floor {
            for k in 0..sites.len() {
                let free = !ctl.exclude.contains(&k) && !ctl.force.contains_key(&k);
                let back_cost = cost_to(k, plain[k]);
                let other = Mover {
                    site: k,
                    serial: false,
                    keeps: 0,
                    cost: back_cost,
                    back_cost,
                };
                let rank = rank_at(k, AdderArch::Ripple)
                    .filter(|_| free && choose(k, true) == Some(AdderArch::Ripple));
                let Some(rank) = rank else {
                    if back_cost > 0 {
                        movers.push(other);
                    }
                    continue;
                };
                // The rank of a region alone does not see what the flow does with a slow
                // chain, so a serial adder that saves little area is not worth its slack.
                // The area test comes first: a region it refuses is not counted as held.
                // The adder the region has shares gates with other regions, and its rank is
                // that of the whole adder: the region gives up its own share of it.
                let share = if plain[k] == base[k] && !faults.shared_full_area {
                    sites[k].own_share()
                } else {
                    1.0
                };
                if !faults.serial_any_gain
                    && rank_at(k, plain[k])
                        .is_some_and(|o| !serial_saves(rank.1, o.1 * share, knobs.serial_min_gain))
                {
                    small += 1;
                    if back_cost > 0 {
                        movers.push(other);
                    }
                    continue;
                }
                let cost = cost_to(k, AdderArch::Ripple);
                let keeps = serial_keeps(
                    rank,
                    cost,
                    times[k].slack_ps,
                    !faults.serial_judge_no_margin,
                );
                if keeps >= floor {
                    movers.push(Mover {
                        site: k,
                        serial: true,
                        keeps,
                        cost,
                        back_cost,
                    });
                } else {
                    if rank.0 >= 0 {
                        held.insert(k);
                    }
                    if back_cost > 0 {
                        movers.push(other);
                    }
                }
            }
            // Regions in series: each was ranked as if the others stayed, so a region behind
            // regions that get slower must keep the slack asked for after their cost.
            if !faults.serial_chains_free {
                let back = serial_chains(bit, &sites, &movers, floor);
                movers.retain(|m| !back.contains(&m.site));
                held.extend(back);
            }
        }
        out.serial_held = held.len() as u64;
        out.serial_small = small;
        let takes_serial: BTreeSet<usize> =
            movers.iter().filter(|m| m.serial).map(|m| m.site).collect();
        let chosen: Vec<AdderArch> = (0..sites.len())
            .map(|k| {
                if takes_serial.contains(&k) {
                    AdderArch::Ripple
                } else {
                    plain[k]
                }
            })
            .collect();
        let mut picks: Vec<Pick> = chosen
            .iter()
            .enumerate()
            .filter(|(k, a)| **a != base[*k])
            .map(|(site, &arch)| Pick {
                site,
                arch,
                graph: graphs[site].clone().filter(|_| arch == AdderArch::Profile),
            })
            .collect();
        // The judgement: a region that moved to a slower adder goes back when its slack in the
        // estimate, less what the move costs in the ranking, is negative.
        let undone_sites =
            judge_picks(&mut picks, &sites, &base, &archs, &site_ranks, &times, &ctl);
        out.undone = undone_sites.len() as u64;
        drop(judge);
        let seed = env.rng(TaskKey(7)).next_u64();
        let self_check = sc_synth::self_check_on(&env.knobs)?;

        // The rebuild of the regions that stay changed, in one batch.
        let mut result: Option<BitIr> = None;
        let mut rebuilt = sc_synth::datapath::Rebuilt::default();
        if !picks.is_empty() {
            let _rebuild = env.live.phase("rebuild");
            let mut ir = bit.clone();
            let rf = RebuildFaults {
                kill_lent: faults.shared_killed,
                blind_check: faults.shared_check_blind,
            };
            // The budget of one call per question: an output it leaves open is a warning.
            let effort = CheckOpts {
                escalation: 0,
                ..sc_synth::check_opts(env, &check, &sat)
            };
            let effort = self_check.then_some((&effort, &env.job));
            rebuilt = rebuild_with(&mut ir, &sites, &picks, seed, effort, rf)?;
            out.check_open = rebuilt.open.len() as u64;
            if let Some(d) = rebuilt.open_warning(&sites) {
                env.emit(d);
            }
            result = Some(ir);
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
        if let Some(floor) = serial_floor {
            // The regions that hold the serial adder by the ranking (taken now, or kept from a
            // run before), and the least slack one of them keeps in the ranking.
            let mut least: Option<Fs> = None;
            for (k, a) in final_arch.iter().enumerate() {
                if *a != AdderArch::Ripple || ctl.force.contains_key(&k) || ctl.exclude.contains(&k)
                {
                    continue;
                }
                out.serial_sites += 1;
                let rank = archs[k]
                    .iter()
                    .position(|x| *x == AdderArch::Ripple)
                    .and_then(|at| site_ranks[k][at]);
                let constrained = times[k].required.iter().any(|r| *r != FS_INF);
                if let Some((s, _)) = rank.filter(|_| constrained) {
                    least = Some(least.map_or(s, |l| l.min(s)));
                }
            }
            if out.serial_sites > 0 || out.serial_held > 0 || out.serial_small > 0 {
                let kept = match least {
                    _ if out.serial_sites == 0 => String::new(),
                    Some(l) => format!(" (the least slack one keeps is {:.1} ps)", ps(l)),
                    None => " (none of them has a required time)".to_owned(),
                };
                let of_period = period_ps.map_or_else(String::new, |p| {
                    format!(
                        " ({} of the longest clock period of {p:.1} ps)",
                        knobs.serial_margin
                    )
                });
                env.emit(Diagnostic::new(
                    ADDER_SERIAL,
                    format!(
                        "{} adder regions are built as serial adders{kept}; the slack asked for is {:.1} ps{of_period}; {} regions whose serial adder meets every required time with less slack keep a prefix adder, and {} whose serial adder saves less than {} of the area",
                        out.serial_sites,
                        ps(floor),
                        out.serial_held,
                        out.serial_small,
                        knobs.serial_min_gain
                    ),
                ));
            }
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
                    skip_detail: None,
                    gates: Some(s.gates.len() as u64),
                    pruned_operands: s.pruned,
                    foreign_gates: s.foreign.len() as u64,
                    lent_gates: u64::from(s.lent),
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
                    slack_ps: Some(t.slack_ps).filter(|s| s.is_finite()),
                    profile_graph: graphs[k].as_ref().map(|g| GraphReport {
                        cells: g.combs.len() as u64,
                        levels: g.depth(),
                    }),
                },
            ));
        }
        reports.sort_by_key(|x| x.0);
        out.report = reports.into_iter().map(|x| x.1).collect();
        if let Some(ir) = result {
            out.gates_made = rebuilt.made;
            out.gates_killed = rebuilt.killed;
            // The architecture of each region that changed, in the region table of the subject
            // and in the list the stage commits.
            for p in &picks {
                let region = sites[p.site].region;
                if let Some(rec) = subject.regions.record(region).copied() {
                    subject.regions.record.set(
                        region.raw(),
                        Some(craft_db::ArithRecord {
                            arch: p.arch.code(),
                            ..rec
                        }),
                    );
                }
                self.picks.push((region, p.arch.code()));
            }
            subject.ir = ir;
            self.rebuilt = true;
        }
        self.out = out;
        Ok(())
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
pub fn choose_architectures(env: &mut Env, db: &mut Db) -> Result<DatapathOut, Diagnostic> {
    if !DatapathKnobs::from_values(&env.knobs)?.select {
        return Ok(DatapathOut::default());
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
    let mut pass = Datapath::new(db);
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

/// Whether region `r` is an adder the pass may rebuild: the record has the kind `Add`. The
/// `Sum` region of a multiplier or add tree is no adder (its final adder, an `Add` region inside
/// it, is the one rebuilt, on the profile of the rows); carry chains and array reads are not
/// either.
#[must_use]
pub fn is_adder(regions: &craft_db::DpRegionTable, r: DpRegionId) -> bool {
    regions
        .record(r)
        .is_some_and(|rec| rec.kind == ArithKind::Add)
}

#[cfg(test)]
mod tests {
    use super::{
        AdderArch, AdderSite, BTreeMap, COST_UNKNOWN, Controls, FS_INF, Fs, Mover, Pick, Times,
        add_cost, candidates_of, is_adder, judge_picks, misses, move_cost, serial_chains,
        serial_floor, serial_is_distinct, serial_keeps, serial_saves, with_serial,
    };
    use craft_db::{ArithKind, ArithRecord, Db};

    const BK: AdderArch = AdderArch::BrentKung;
    const KS: AdderArch = AdderArch::KoggeStone;

    /// Only an `Add` region is rebuilt as an adder; the sum region around it is not.
    /// Mutation: `ArithKind::Sum` taken as an adder fails the first loop.
    #[test]
    fn only_an_add_region_is_an_adder() {
        let mut db = Db::new();
        let mut t = db.begin();
        let rec = |kind, parent| ArithRecord {
            kind,
            width: 4,
            parent,
            arch: 0,
        };
        let sum = t.add_dp_region_with("top.sum0", rec(ArithKind::Sum, None));
        let add = t.add_dp_region_with("top.add0", rec(ArithKind::Add, Some(sum)));
        let carry = t.add_dp_region_with("top.carry0", rec(ArithKind::CarryOut, None));
        let array = t.add_dp_region_with("top.array0", rec(ArithKind::ArrayRead, None));
        let plain = t.add_dp_region("op");
        let _ = t.commit("regions");
        let d = db.snapshot().design;
        assert!(is_adder(&d.dp_regions, add));
        for r in [sum, carry, array, plain] {
            assert!(!is_adder(&d.dp_regions, r), "{r}");
        }
    }

    #[test]
    fn the_architecture_a_region_has_competes_when_the_list_lacks_it() {
        assert_eq!(candidates_of(vec![BK], KS, None), vec![KS, BK]);
    }

    #[test]
    fn the_architecture_a_region_has_is_not_added_twice() {
        assert_eq!(candidates_of(vec![BK, KS], KS, None), vec![BK, KS]);
    }

    #[test]
    fn the_ripple_adder_is_never_offered() {
        assert_eq!(candidates_of(vec![BK], AdderArch::Ripple, None), vec![BK]);
    }

    /// The record of a region keeps the code `profile` and not the graph, so the graph a region
    /// holds cannot be built alone to be timed: it is no candidate of a rerun.
    #[test]
    fn the_graph_of_an_arrival_profile_that_a_region_holds_is_not_ranked_again() {
        assert_eq!(
            candidates_of(vec![BK, KS], AdderArch::Profile, None),
            vec![BK, KS]
        );
    }

    #[test]
    fn a_forced_architecture_joins_the_list_and_the_base_does_not() {
        assert_eq!(
            candidates_of(vec![BK], KS, Some(AdderArch::Sklansky)),
            vec![BK, AdderArch::Sklansky]
        );
    }

    /// A rank in fs and um2: the slack is `ps` ps.
    fn rank(ps: i64) -> (Fs, f64) {
        (ps * 1000, 1.0)
    }

    /// The move costs the difference of the ranks and the region goes back when what the estimate
    /// leaves is less than that. Mutation: a cost that is not taken (`loss = 0`) keeps the first
    /// case, one with the sign flipped puts the second back.
    #[test]
    fn a_region_goes_back_when_the_slack_does_not_cover_the_cost_of_the_move() {
        assert!(misses(30.0, Some(rank(50)), Some(rank(0))));
        assert!(!misses(60.0, Some(rank(50)), Some(rank(0))));
        assert!(!misses(50.0, Some(rank(50)), Some(rank(0))));
    }

    /// A pick the ranking finds faster than the base is never put back, even in a region that
    /// misses with the base (the move helps it).
    #[test]
    fn a_pick_that_ranks_faster_stays_even_in_a_region_that_misses() {
        assert!(!misses(10.0, Some(rank(0)), Some(rank(50))));
        assert!(!misses(-1.0, Some(rank(0)), Some(rank(50))));
        assert!(!misses(-100.0, Some(rank(-20)), Some(rank(-10))));
    }

    /// A region with a base `base_arch` that has `slack` ps in the estimate, whose pick `pick` and
    /// base rank `base_ps` and `pick_ps` ps, forced or not, as `judge_picks` reads it.
    fn judged(
        base_arch: AdderArch,
        pick: AdderArch,
        (slack, base_ps, pick_ps): (f64, i64, i64),
        forced: bool,
    ) -> (usize, Vec<usize>) {
        use craft_bit::{BModuleId, Lit, NodeId};
        use craft_core::id::DpRegionId;
        let lits = |from: u32| -> Vec<Lit> {
            (0..8)
                .map(|k| Lit::new(NodeId::new(from + k), false))
                .collect()
        };
        let site = AdderSite {
            module: BModuleId::new(0),
            region: DpRegionId::new(0),
            a: lits(2),
            b: lits(20),
            cin: Lit::new(NodeId::new(0), false),
            want: vec![Some(0)],
            outs: vec![Lit::new(NodeId::new(40), false)],
            gates: Vec::new(),
            pruned: 0,
            foreign: Vec::new(),
            lent: 0,
        };
        let times = [Times {
            arrive: BTreeMap::new(),
            required: vec![0],
            load: vec![0.0],
            slack_ps: slack,
        }];
        let archs = vec![vec![base_arch, pick]];
        let ranks = vec![vec![Some(rank(base_ps)), Some(rank(pick_ps))]];
        let mut ctl = Controls::default();
        if forced {
            ctl.force.insert(0, pick);
        }
        let mut picks = vec![Pick {
            site: 0,
            arch: pick,
            graph: None,
        }];
        let undone = judge_picks(
            &mut picks,
            &[site],
            &[base_arch],
            &archs,
            &ranks,
            &times,
            &ctl,
        );
        (picks.len(), undone.into_iter().collect())
    }

    /// A pick with more levels whose slack does not cover its cost goes back; with the slack, or
    /// forced, or with fewer levels, it stays. Mutations: dropping the `slower` gate puts the
    /// third case back, dropping the force guard puts the fourth back.
    #[test]
    fn the_judgement_puts_back_a_deeper_pick_that_misses_and_nothing_else() {
        // Kogge-Stone is the base, Brent-Kung (more levels) the pick, 50 ps slower in the rank.
        assert_eq!(judged(KS, BK, (30.0, 50, 0), false), (0, vec![0]));
        assert_eq!(judged(KS, BK, (60.0, 50, 0), false), (1, vec![]));
        // Fewer levels: the move from Brent-Kung to Kogge-Stone is never judged.
        assert_eq!(judged(BK, KS, (-100.0, 50, 0), false), (1, vec![]));
        // Forced: stays whatever the slack.
        assert_eq!(judged(KS, BK, (30.0, 50, 0), true), (1, vec![]));
    }

    /// No constraint (slack or a rank without a required time) or a candidate that was not ranked
    /// never puts a region back.
    #[test]
    fn a_region_without_a_constraint_or_a_rank_stays() {
        assert!(!misses(f64::INFINITY, Some(rank(50)), Some(rank(-500))));
        assert!(!misses(-10.0, Some((FS_INF, 1.0)), Some(rank(-500))));
        assert!(!misses(-10.0, Some(rank(50)), Some((FS_INF, 1.0))));
        assert!(!misses(-10.0, None, Some(rank(-500))));
        assert!(!misses(-10.0, Some(rank(50)), None));
    }

    /// The serial adder joins the candidates last and once, and the serial graph is no candidate
    /// of its own at a width where it is the Brent-Kung graph. Mutation: a graph that is
    /// always distinct fails the second assertion.
    #[test]
    fn the_serial_adder_is_the_last_candidate_unless_a_candidate_has_its_graph() {
        assert_eq!(with_serial(vec![BK, KS]), vec![BK, KS, AdderArch::Ripple]);
        assert!(serial_is_distinct(&[BK, KS], 16));
        assert!(!serial_is_distinct(&[BK], 2));
        assert_eq!(
            with_serial(vec![BK, AdderArch::Ripple]),
            vec![BK, AdderArch::Ripple]
        );
    }

    /// The slack asked of a serial adder is the share of the period in fs, and there is none
    /// without a period. Mutation: a margin in ps fails the first line, a default period the
    /// last three.
    #[test]
    fn the_slack_asked_of_a_serial_adder_is_a_share_of_the_period() {
        assert_eq!(serial_floor(Some(2000.0), 0.10), Some(200_000));
        assert_eq!(serial_floor(Some(2000.0), 0.0), Some(0));
        assert_eq!(serial_floor(None, 0.10), None);
        assert_eq!(serial_floor(Some(f64::INFINITY), 0.10), None);
        assert_eq!(serial_floor(Some(0.0), 0.10), None);
    }

    /// The serial adder must save the share of the area of the other choice. Mutation: a share
    /// of its own area fails the second line.
    #[test]
    fn the_serial_adder_must_save_a_share_of_the_area_of_the_other_choice() {
        assert!(serial_saves(90.0, 100.0, 0.10));
        assert!(!serial_saves(91.0, 100.0, 0.10));
        assert!(serial_saves(100.0, 100.0, 0.0));
        assert!(!serial_saves(100.5, 100.0, 0.0));
    }

    /// A move costs the difference of the two ranks, never less than 0, and an unknown cost
    /// without one of them. Mutation: the difference the other way round fails the first line.
    #[test]
    fn the_cost_of_a_move_is_the_difference_of_the_ranks() {
        assert_eq!(move_cost(Some(rank(500)), Some(rank(120))), 380_000);
        assert_eq!(move_cost(Some(rank(100)), Some(rank(120))), 0);
        assert_eq!(move_cost(None, Some(rank(120))), COST_UNKNOWN);
        assert_eq!(move_cost(Some(rank(500)), None), COST_UNKNOWN);
        assert_eq!(add_cost(1, 2), 3);
        assert_eq!(add_cost(COST_UNKNOWN, 2), COST_UNKNOWN);
        assert_eq!(add_cost(COST_UNKNOWN, COST_UNKNOWN), COST_UNKNOWN);
    }

    /// A region keeps the lower of the rank of the serial adder and of its slack in the estimate
    /// less the cost of the move; the rank alone with no slack in the estimate or no cost.
    /// Mutations: the higher of the two fails the first two lines, a missing estimate read as 0
    /// the third.
    #[test]
    fn a_region_keeps_the_lower_of_the_rank_and_the_estimate_less_the_cost() {
        assert_eq!(serial_keeps(rank(120), 380_000, 450.0, true), 70_000);
        assert_eq!(serial_keeps(rank(120), 380_000, 600.0, true), 120_000);
        assert_eq!(
            serial_keeps(rank(120), 380_000, f64::INFINITY, true),
            120_000
        );
        assert_eq!(serial_keeps(rank(120), COST_UNKNOWN, 450.0, true), 120_000);
        assert_eq!(serial_keeps(rank(120), 380_000, 450.0, false), 120_000);
    }

    /// Two regions in series in one module, and a third whose result feeds its own operand
    /// through a gate outside it: `a, b -> [r0] -> g -> [r1]`, and `[r2] -> h -> [r2]`.
    fn chain_ir() -> (craft_bit::BitIr, Vec<AdderSite>) {
        use craft_bit::{BitIr, Lit};
        use craft_core::id::DpRegionId;
        let mut ir = BitIr::new();
        let top = ir.add_module("top");
        let a = ir.add_input(top, "a", 0).unwrap();
        let b = ir.add_input(top, "b", 0).unwrap();
        let c = ir.add_input(top, "c", 0).unwrap();
        let first = ir.and(top, a, b, None).unwrap();
        let between = ir.and(top, first, c, None).unwrap();
        let second = ir.and(top, between, c, None).unwrap();
        // The operand of the third region is a gate that reads its result.
        let fed = ir.and(top, a, c, None).unwrap();
        let third = ir.and(top, fed, b, None).unwrap();
        ir.set_fanin(fed.node(), 0, third).unwrap();
        let site = |k: u32, x: Lit, y: Lit, out: Lit| AdderSite {
            module: top,
            region: DpRegionId::new(k),
            a: vec![x],
            b: vec![y],
            cin: Lit::FALSE,
            want: vec![Some(0)],
            outs: vec![out],
            gates: vec![out.node()],
            pruned: 0,
            foreign: Vec::new(),
            lent: 0,
        };
        (
            ir,
            vec![
                site(0, a, b, first),
                site(1, between, c, second),
                site(2, fed, b, third),
            ],
        )
    }

    fn mover(site: usize, serial: bool, keeps: i64, cost: i64) -> Mover {
        Mover {
            site,
            serial,
            keeps: keeps * 1000,
            cost: cost * 1000,
            back_cost: 0,
        }
    }

    /// A region behind a mover keeps the serial adder only with the slack asked for after the
    /// cost in front, whether the mover in front is a serial pick or a forced region, and a
    /// region alone is never refused. Mutations: a cost in front that is not added keeps the
    /// first and third cases, a floor read as 0 the first.
    #[test]
    fn a_region_behind_a_mover_pays_for_the_cost_in_front() {
        let (ir, sites) = chain_ir();
        let back = |movers: &[Mover], floor: i64| -> Vec<usize> {
            serial_chains(&ir, &sites, movers, floor * 1000)
                .into_iter()
                .collect()
        };
        let front = mover(0, true, 500, 50);
        assert_eq!(back(&[front, mover(1, true, 100, 30)], 60), vec![1]);
        assert_eq!(
            back(&[front, mover(1, true, 100, 30)], 50),
            Vec::<usize>::new()
        );
        assert_eq!(
            back(&[mover(0, false, 0, 50), mover(1, true, 100, 30)], 60),
            vec![1]
        );
        assert_eq!(back(&[mover(1, true, 100, 30)], 60), Vec::<usize>::new());
        // The order of the list does not decide: the region in front is decided first.
        assert_eq!(back(&[mover(1, true, 100, 30), front], 60), vec![1]);
    }

    /// A refused region costs the regions behind it what its other choice costs, here nothing:
    /// a mover in front of the first region leaves it 20 ps where 50 are asked for, and the
    /// second region then has only the 40 ps of that mover in front. Mutation: a refused region
    /// that still charges its serial cost refuses the second region too.
    #[test]
    fn a_refused_region_costs_what_its_other_choice_costs() {
        let (ir, mut sites) = chain_ir();
        // A region whose result is the operand `a` of the first one.
        let a = sites[0].a[0];
        let mut front = sites[0].clone();
        front.a = vec![sites[0].b[0]];
        front.outs = vec![a];
        sites.push(front);
        let movers = [
            mover(3, false, 0, 40),
            mover(0, true, 60, 500),
            mover(1, true, 100, 30),
        ];
        let back: Vec<usize> = serial_chains(&ir, &sites, &movers, 50_000)
            .into_iter()
            .collect();
        assert_eq!(back, vec![0]);
    }

    /// A region whose results reach its own operands has an unknown cost in front: it does not
    /// take the serial adder. Mutation: a loop read as no cost keeps it.
    #[test]
    fn a_region_in_a_loop_does_not_take_the_serial_adder() {
        let (ir, sites) = chain_ir();
        let back: Vec<usize> = serial_chains(
            &ir,
            &sites,
            &[mover(0, true, 500, 50), mover(2, true, 500, 50)],
            0,
        )
        .into_iter()
        .collect();
        assert_eq!(back, vec![2]);
    }

    /// A region of the lowering has Brent-Kung, and no candidate of the catalogue the stage
    /// ranks has more levels, so from the lowering the judgement never has a region to put back:
    /// it acts on a rerun, which starts from the stored architecture.
    #[test]
    fn no_candidate_of_the_catalogue_is_deeper_than_the_adder_of_the_lowering() {
        for w in 2..=128 {
            let bk = BK.graph(w).depth();
            for a in AdderArch::datapath_candidates(w, usize::MAX, true) {
                assert!(
                    a.graph(w).depth() <= bk,
                    "width {w}: {} has more levels",
                    a.name()
                );
            }
        }
    }
}
