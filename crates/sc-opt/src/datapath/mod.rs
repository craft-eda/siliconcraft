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
use sc_synth::prefix::AdderArch;
use sc_synth::{BitSubject, DatapathKnobs, DontUse, FS_INF, Fs, MapKnobs, MatchLib, SynthKnobs};
use sc_timing::{TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::Serialize;

use self::trial::{site_times, slack_in, trial, with_net};
use self::truth::{Spec, Truth};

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
        "SYN1408", "SYN1409", "SYN1410", "SYN1411", "SYN1412", "APP1450",
    ])
    .with_phases(&["estimate", "rank", "judge", "rebuild"])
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
        let (sites, skipped) = {
            let _s = tracing::info_span!("dp_adder_sites").entered();
            adder_sites(bit, &is_add)
        };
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
        let mut first = {
            let _s = tracing::info_span!("dp_est_trial").entered();
            trial(env, self.db, an, bit, &lib, libs, &map_opts(&map, 0))?
        };
        let times = {
            let _s = tracing::info_span!("dp_site_times").entered();
            site_times(env, &mut first, &sites)?
        };
        an.discard(first.prov);
        drop(estimate);
        out.trials = 1;

        // The ranking: each candidate mapped as the flow maps and timed at the times.
        let rank = env.live.phase("rank");
        let opts = map_opts(&map, 2);
        let Some(truth) = ({
            let _s = tracing::info_span!("dp_truth_new").entered();
            Truth::new(libs, &lib, &opts, &tk, &wk, None)
        }) else {
            return Err(Diagnostic::new(
                SYN1406,
                "the usable library has no inverter to drive the candidate adders",
            ));
        };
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
        let lists = {
            let _s = tracing::info_span!("dp_candidates").entered();
            sc_kernel::try_map(&widths, |_, &w| Ok(AdderArch::datapath_candidates(w, cap)))?
        };
        let by_width: BTreeMap<usize, Vec<AdderArch>> = widths.into_iter().zip(lists).collect();
        let archs: Vec<Vec<AdderArch>> = sites
            .iter()
            .enumerate()
            .map(|(k, s)| {
                if ctl.exclude.contains(&k) {
                    return Vec::new();
                }
                let mut v = by_width.get(&s.live()).cloned().unwrap_or_default();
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
        let seed = env.rng(TaskKey(7)).next_u64();
        let self_check = sc_synth::self_check_on(&env.knobs)?;

        // The judgement: a second trial on the Bit IR with the choices made.
        let mut result: Option<BitIr> = None;
        let mut undone_sites: BTreeSet<usize> = BTreeSet::new();
        let mut rebuilt = sc_synth::datapath::Rebuilt::default();
        if !picks.is_empty() {
            let judge = env.live.phase("judge");
            let mut ir = {
                let _s = tracing::info_span!("dp_judge_clone").entered();
                bit.clone()
            };
            rebuilt = {
                let _s = tracing::info_span!("dp_judge_rebuild").entered();
                rebuild(&mut ir, &sites, &picks, seed, self_check)?
            };
            let mut second = {
                let _s = tracing::info_span!("dp_judge_trial").entered();
                trial(env, self.db, an, &ir, &lib, libs, &map_opts(&map, 0))?
            };
            out.trials = 2;
            let mut undone: Vec<usize> = Vec::new();
            let _js = tracing::info_span!("dp_judge_slack").entered();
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
                let slack = slack_in(second.prov.gain(&second.fork, env)?, e, &results, &env.job)?;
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
                    let _rebuild = env.live.phase("rebuild");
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
    use super::is_adder;
    use sc_db::{ArithKind, ArithRecord, Db};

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
}
