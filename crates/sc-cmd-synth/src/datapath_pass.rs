//! `datapath` as a pass of the runner on a [`BitSubject`]: the architecture of every adder
//! region, chosen from the times of a trial map, before the map.
//!
//! The pass reads the knobs `datapath.*`, `map.*`, `synth.*`, `timing.*` and `wire.*` from the
//! environment and the constraints (the SDC) from the database it borrows: each trial map is
//! written into a fork of that database and timed by the netlist timer, which is leased from
//! the analyses of the step ([`sc_opt::provider::NetlistTiming`]) and dropped when its times
//! are read. The Bit IR and the region table are the subject: the pass rebuilds the regions that
//! change in `subject.ir` and sets their architecture in `subject.regions`; what the stage
//! commits (the Bit IR, the architecture codes) it reads from the pass.
//!
//! The check is exempt: [`sc_synth::datapath::rebuild`] compares each new adder with the region
//! it replaces by simulation when `run.self_check` is on, and the runner verifies the Bit IR.
//!
//! Parallel: the candidates of all regions are one list of tasks by cost (`try_map_costed`);
//! the trial map and the timer build are parallel as they are in the stage `map`; the reads of the
//! times of the regions are serial (the provider takes `&mut self`), one call for each region
//! sized by its own gates; the undo decision is one comparison per region. Memory: threads
//! times the largest candidate module, plus one netlist in a fork of the database while a trial
//! is timed.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_bit::{BitIr, Lit};
use sc_check::CheckKnobs;
use sc_core::id::DpRegionId;
use sc_db::{ArithKind, Db};
use sc_kernel::{Env, TaskKey, fail_in};
use sc_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_synth::adders::pick;
use sc_synth::codes::{SYN1402, SYN1404, SYN1406, SYN1407};
use sc_synth::datapath::{Pick, Skip, adder_sites, rebuild};
use sc_synth::prefix::AdderArch;
use sc_synth::{BitSubject, DatapathKnobs, DontUse, FS_INF, Fs, MapKnobs, MatchLib, SynthKnobs};
use sc_timing::{TimingKnobs, WireKnobs};

use crate::adder_truth::{Spec, Truth};
use crate::datapath::{
    CandidateReport, Datapath as Output, RegionReport, controls, map_opts, profile, ps,
    region_name, site_times, slack_in, trial, with_net,
};

/// The choice of the architecture of every adder region.
pub(crate) struct Datapath<'a> {
    /// The database of the design, borrowed for the run: the trial maps are written into forks
    /// of it, so the constraints and the library of the design are the ones of the step.
    db: &'a Db,
    /// What the last run did, for the stage to report.
    pub out: Output,
    /// The regions whose architecture changed, with the architecture code, in region order of
    /// the choice; the stage commits them with the Bit IR.
    pub picks: Vec<(DpRegionId, u32)>,
    /// True when the last run rebuilt at least one region: the Bit IR of the subject differs.
    pub rebuilt: bool,
}

impl<'a> Datapath<'a> {
    /// A pass that reads the constraints of `db`.
    pub(crate) fn new(db: &'a Db) -> Self {
        Datapath {
            db,
            out: Output::default(),
            picks: Vec::new(),
            rebuilt: false,
        }
    }

    /// The description of the pass. Its check is exempt: the rebuild compares each new adder
    /// with its region, and the runner verifies the Bit IR.
    pub(crate) const META: PassMeta = PassMeta::new(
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
        self.out = Output::default();
        self.picks.clear();
        self.rebuilt = false;
        let mut an = sc_kernel::take(env);
        let r = self.select(subject, env, &mut an);
        sc_kernel::put_back(env, an, r)
    }
}

impl Datapath<'_> {
    /// The estimate, the ranking, the judgement and the rebuild, on the analyses of the session:
    /// the provider of each trial map is leased from them and dropped when its times are read.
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
        let mut out = Output {
            enabled: knobs.select,
            ..Output::default()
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
        let mut first = trial(env, self.db, an, bit, &lib, libs, &map_opts(&map, 0))?;
        let times = site_times(env, &mut first, &sites)?;
        an.discard(first.prov);
        drop(estimate);
        out.trials = 1;

        // The ranking: each candidate mapped as the flow maps and timed at the times.
        let rank = env.live.phase("rank");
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
        let seed = env.rng(TaskKey(7)).next_u64();
        let self_check = sc_synth::self_check_on(&env.knobs)?;

        // The judgement: a second trial on the Bit IR with the choices made.
        let mut result: Option<BitIr> = None;
        let mut undone_sites: BTreeSet<usize> = BTreeSet::new();
        let mut rebuilt = sc_synth::datapath::Rebuilt::default();
        if !picks.is_empty() {
            let judge = env.live.phase("judge");
            let mut ir = bit.clone();
            rebuilt = rebuild(&mut ir, &sites, &picks, seed, self_check)?;
            let mut second = trial(env, self.db, an, &ir, &lib, libs, &map_opts(&map, 0))?;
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
                let slack = slack_in(&mut second.prov, e, &results, &env.job)?;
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
