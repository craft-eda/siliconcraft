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
//! it replaces by simulation when `run.self_check` is on, and the runner verifies the Bit IR.
//!
//! Parallel: the candidates of all regions are one list of tasks by cost (`try_map_costed`);
//! the trial map and the timer build are parallel as they are in the stage `map`; the reads of the
//! times of the regions are serial (the timer view takes `&mut self`), one call for each region
//! sized by its own gates; the undo decision is one comparison per region. Memory: threads
//! times the largest candidate module, plus one netlist in a fork of the database while a trial
//! is timed.

mod profile;
mod trial;
pub mod truth;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_bit::{BIT, BitIr, Lit};
use sc_check::CheckKnobs;
use sc_core::id::DpRegionId;
use sc_core::names::NameLookup as _;
use sc_db::{ArithKind, Db};
use sc_kernel::{Env, TaskKey, fail_in};
use sc_pass::{CheckKind, IrKind, NoCheck, Pass, PassMeta, run_pass};
use sc_synth::MapOpts;
use sc_synth::adders::pick;
use sc_synth::codes::{
    SYN1402, SYN1403, SYN1404, SYN1406, SYN1407, SYN1408, SYN1409, SYN1410, SYN1411, SYN1412,
};
use sc_synth::datapath::{AdderSite, Pick, Skip, adder_sites, rebuild};
use sc_synth::prefix::{AdderArch, PrefixGraph};
use sc_synth::{BitSubject, DatapathKnobs, DontUse, FS_INF, Fs, MapKnobs, MatchLib, SynthKnobs};
use sc_timing::{TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::Serialize;

use self::trial::{Times, Trial, site_times, trial};
use self::truth::{Spec, Truth};
use crate::codes::ADDER_PROFILE_TOO_WIDE;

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
    /// The regions of each architecture family after the step.
    pub by_family: BTreeMap<String, u64>,
    /// The gates the new adders hold.
    pub gates_made: u64,
    /// The gates of the old adders that were removed.
    pub gates_killed: u64,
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
    /// One entry for each adder region, in region order: what the step read, timed and chose.
    pub report: Vec<RegionReport>,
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
    let chunk_ranks = sc_kernel::try_map_costed(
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

/// The most ranks of one structure that one task times after mapping it once (see the rank).
const RANKS_PER_MAP: usize = 16;

/// The architectures ranked for one region: the catalogue list of its width, the forced
/// architecture when there is one, else the architecture the region has now, so a region moves
/// only to an adder that beats the one it has under the same times. The ripple adder is never
/// added (it is not offered), and neither is the graph of an arrival profile that a region
/// holds: the record keeps its code and not the graph, so it cannot be built again to be timed.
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
        "SYN1408", "SYN1409", "SYN1410", "SYN1411", "SYN1412", "SYN1413", "APP1450", "OPT0154",
        "OPT0155",
    ])
    .with_phases(&["estimate", "rank", "profile", "judge", "rebuild"])
    .with_facts(
        &[Fact::Bit, Fact::Library, Fact::Constraints],
        &[Fact::Datapath],
        &[Fact::Netlist],
    )
    .with_check(CheckKind::Exempt {
        reason: "the rebuild compares each new adder with the region it replaces by simulation, and the runner verifies the Bit IR",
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
        let mut an = sc_kernel::take(env);
        let r = self.select(subject, env, &mut an);
        sc_kernel::put_back(env, an, r)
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
        an: &mut sc_kernel::Analyses,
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
        CheckKnobs::from_values(&env.knobs)?;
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
        let times = site_times(env, &mut first, &sites)?;
        // The netlist of the estimate and its timer go before the ranking: nothing reads them
        // again, and the rank (and a rebuilt copy of the Bit IR) need the memory.
        let Trial {
            prov,
            fork,
            nets,
            copies,
        } = first;
        an.discard(prov);
        drop((fork, nets, copies));
        drop(estimate);
        out.trials = 1;

        // The ranking: each candidate mapped as the flow maps and timed at the times.
        let rank = env.live.phase("rank");
        let opts = map_opts(&map, 2);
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
        let lists = sc_kernel::try_map(&widths, |_, &w| {
            Ok(AdderArch::datapath_candidates(
                w,
                cap,
                knobs.corners && !faults.no_corners,
            ))
        })?;
        let by_width: BTreeMap<usize, Vec<AdderArch>> = widths.into_iter().zip(lists).collect();
        let archs: Vec<Vec<AdderArch>> = sites
            .iter()
            .enumerate()
            .map(|(k, s)| {
                if ctl.exclude.contains(&k) {
                    return Vec::new();
                }
                candidates_of(
                    by_width.get(&s.live()).cloned().unwrap_or_default(),
                    base[k],
                    ctl.force.get(&k).copied(),
                )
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
        // The choice of each region: the first of the candidates that none beats.
        let mut chosen: Vec<AdderArch> = Vec::with_capacity(sites.len());
        for (k, v) in archs.iter().enumerate() {
            let r = &site_ranks[k];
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
            .map(|(site, &arch)| Pick {
                site,
                arch,
                graph: graphs[site].clone().filter(|_| arch == AdderArch::Profile),
            })
            .collect();
        // The judgement: a region that moved to a slower adder goes back when its slack in the
        // estimate, less what the move costs in the ranking, is negative.
        let judge = env.live.phase("judge");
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
            rebuilt = rebuild(&mut ir, &sites, &picks, seed, self_check)?;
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
                        Some(sc_db::ArithRecord {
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
pub fn is_adder(regions: &sc_db::DpRegionTable, r: DpRegionId) -> bool {
    regions
        .record(r)
        .is_some_and(|rec| rec.kind == ArithKind::Add)
}

#[cfg(test)]
mod tests {
    use super::{
        AdderArch, AdderSite, BTreeMap, Controls, FS_INF, Fs, Pick, Times, candidates_of, is_adder,
        judge_picks, misses,
    };
    use sc_db::{ArithKind, ArithRecord, Db};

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
        use sc_bit::{BModuleId, Lit, NodeId};
        use sc_core::id::DpRegionId;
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
