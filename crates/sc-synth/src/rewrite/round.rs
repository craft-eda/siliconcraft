//! One round of a scoped rewrite.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_check::CheckOpts;
use sc_core::id::{InstId, ModuleId, NetId};
use sc_core::names::NameLookup;
use sc_db::Snapshot;
use sc_kernel::{Env, Job};

use super::generator::{Choice, RegionGenerator};
use super::hooks::Hooks;
use super::report::{NoopWhy, Planned, ScopeReport};
use super::state::{EngineState, Names};
use crate::codes::{SYN0418, SYN0507};
use crate::net_region::{
    GateInst, NetRegion, check_region, cover_is_current, grow_with, import_after, import_region,
    split_by_cost,
};
use crate::timing::{Bounds, ModuleNets};
use crate::{MapOpts, MatchLib, ModuleTimes, RegionCover, no_buffer, splice};
use sc_bit::Lit;

/// The regions of a wave, as a multiple of the thread count: enough that work stealing has
/// many small tasks, few enough that a wave stays small.
const WAVE_PER_THREAD: usize = 4;

/// What a round reads of the timer. The provider of `sc-app` implements it on the netlist timer;
/// this crate never depends on `sc-timing`.
pub trait RoundTiming {
    /// The slack of each gate of `gates` (module, then instance order); NaN for a gate none of
    /// whose nets the timer knows.
    ///
    /// # Errors
    /// The errors of the timer.
    fn gate_slack_ready(
        &mut self,
        gates: &[(ModuleId, Vec<GateInst>)],
        job: &Job,
    ) -> Result<Vec<f64>, Diagnostic>;

    /// The times of the region of module nets `e` made of `gates`: the arrivals at `inputs` and
    /// the required times and loads at `outputs`.
    ///
    /// # Errors
    /// The errors of the timer.
    fn times_in(
        &mut self,
        e: &ModuleNets,
        gates: &[InstId],
        inputs: &[Lit],
        outputs: &[Lit],
        job: &Job,
    ) -> Result<Bounds, Diagnostic>;

    /// Whether net `n` is a constant of the timer (a tie, a case analysis or a value propagated
    /// from them).
    fn net_is_constant(&self, n: NetId) -> bool;
}

/// One region of a module, read and timed, ready to cover.
struct Prepared {
    /// The place of the region in the plan, for its patterns.
    index: usize,
    module: ModuleId,
    region: NetRegion,
    times: ModuleTimes,
    /// Whether a leaf of the region is a constant net of the timer (the gates around such nets
    /// are out of the plan, so this is a guard).
    const_leaf: bool,
}

/// What a wave of the plan holds besides the regions.
struct Wave<'a> {
    libs: &'a sc_db::LibSet,
    lib: &'a MatchLib,
    opts: &'a MapOpts,
    rw: &'a dyn RegionGenerator,
    checks: Option<&'a CheckOpts>,
    live: &'a sc_api::live::Live,
    before: &'a sc_db::Design,
    hooks: &'a dyn Hooks,
}

/// Whether the cover `c` of region `p` has less area than the cells it replaces, with the
/// buffers of its feeds.
fn shrinks(
    w: &Wave<'_>,
    p: &Prepared,
    c: &RegionCover,
    buffer: Option<crate::RegionBuffer>,
) -> bool {
    let old = region_area(w.before, w.libs, &p.region.region.gates);
    let feeds = f64::from(u32::try_from(c.feeds.len()).unwrap_or(u32::MAX));
    let feed = buffer
        .and_then(|b| w.libs.master(b.cell).area_um2)
        .unwrap_or(0.0)
        * feeds;
    c.area + feed + w.hooks.inflated(p.index) < old - 1e-9
}

/// The summed area of the cells of the gates `gates` of a region (one row per root, a cell with
/// two outputs once), in um^2.
fn region_area(d: &sc_db::Design, libs: &sc_db::LibSet, gates: &[(sc_bit::Lit, InstId)]) -> f64 {
    let ids: BTreeSet<InstId> = gates.iter().map(|g| g.1).collect();
    ids.into_iter()
        .map(|i| match *d.insts.master.get(i.raw()) {
            sc_db::MasterRef::LibCell(c) => libs.master(c).area_um2.unwrap_or(0.0),
            sc_db::MasterRef::Module(_) => 0.0,
        })
        .sum()
}

/// The cells of the design `d` that have two outputs among `insts`.
fn two_output_cells(d: &sc_db::Design, insts: impl Iterator<Item = InstId>) -> u32 {
    let Some(libs) = d.libs.as_deref() else {
        return 0;
    };
    let n = insts
        .filter(|i| {
            matches!(*d.insts.master.get(i.raw()), sc_db::MasterRef::LibCell(c)
                if libs.master(c).pins.iter()
                    .filter(|p| p.direction == sc_db::library::PinDirection::Output).count() > 1)
        })
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Covers, splices and checks the regions of `wave` (in this order of regions) into `t`. A region
/// whose cover is the cells it has, or reads a constant, is left as it is and counted.
#[allow(clippy::too_many_lines, reason = "the waves of one round in order")]
fn run_wave(
    t: &mut sc_db::Txn<'_>,
    w: &Wave<'_>,
    wave: &[Prepared],
    names: &mut Names<'_>,
    report: &mut ScopeReport,
) -> Result<(), Vec<Diagnostic>> {
    let one = |d: Diagnostic| vec![d];
    let cover_phase = w.live.phase("cover");
    let choices: Vec<Choice> = sc_kernel::try_map(wave, |_, p| {
        w.rw.choose(w.before, &p.region, &p.times, w.lib, w.opts)
    })
    .map_err(one)?;
    drop(cover_phase);
    // The buffer of the cover's cells is looked up once. A region whose cover needs a buffer
    // for an output and finds none is left as it is, and says so.
    let buffer = w.lib.buffer();
    // The subject a region is spliced from: the region as read, or the candidate of `choose`.
    let mut kept: Vec<(&Prepared, &RegionCover, &NetRegion)> = Vec::with_capacity(wave.len());
    for (p, ch) in wave.iter().zip(&choices) {
        let (c, subject, other) = match ch {
            Choice::Skip(why) => {
                *report.left.entry((*why).to_owned()).or_insert(0) += 1;
                continue;
            }
            Choice::Same(c) => (c, &p.region, None),
            Choice::Other(cand) => (&cand.cover, &cand.region, Some(cand.name.as_str())),
        };
        if buffer.is_none() && !c.feeds.is_empty() {
            let name = t
                .name(*t.design().modules.name.get(p.module.raw()))
                .to_owned();
            report.notes.push(no_buffer(&name, c.feeds.len()));
            report.no_buffer += 1;
            continue;
        }
        // A cover that drives an output from a constant or reads one, and a region that reads
        // a constant net of the timer, is left to the logic optimisation: an edit there makes
        // the timer build again.
        let const_cover = c
            .gates
            .iter()
            .any(|g| g.inputs.iter().any(|l| l.node().raw() == 0))
            || c.feeds.iter().any(|(_, s)| s.node().raw() == 0)
            || w.hooks.constant_cover(p.region.region.gates.len());
        if p.const_leaf || const_cover {
            report.constant_left += 1;
            report.constant_cover += u32::from(const_cover);
            continue;
        }
        report.regions += 1;
        report.leaf_nets.extend(p.region.leaf_nets.iter().copied());
        if let Some(name) = other {
            *report.chosen.entry(name.to_owned()).or_insert(0) += 1;
            report.spliced += 1;
            kept.push((p, c, subject));
            continue;
        }
        if cover_is_current(w.before, &p.region, c) {
            report.unchanged += 1;
            report
                .unchanged_ids
                .extend(p.region.region.gates.iter().map(|g| g.1));
            continue;
        }
        // A rewrite that only shrinks never makes a region bigger: a cover with at least the
        // area of the cells it replaces (and the buffers of its feeds) leaves the region as it
        // is.
        if w.rw.shrink_only() && !shrinks(w, p, c, buffer) {
            report.skipped_larger += 1;
            continue;
        }
        report.spliced += 1;
        kept.push((p, c, subject));
    }
    let wave: Vec<&Prepared> = kept.iter().map(|k| k.0).collect();
    let mut afters: Vec<NetRegion> = Vec::new();
    for &(p, c, subject) in &kept {
        let splice_phase = w.live.phase("splice");
        let next = names.next(p.module);
        let s = splice(
            &subject.ir,
            t,
            w.libs,
            buffer,
            &subject.nets,
            &subject.region,
            &subject.outputs,
            c,
            next,
        )
        .map_err(one)?;
        report.replaced += u32::try_from(s.deleted.len()).unwrap_or(u32::MAX);
        report.created += u32::try_from(s.created.len()).unwrap_or(u32::MAX);
        report.relaxed += c.timing.as_ref().map_or(0, |x| x.relaxed);
        report.multi_before += two_output_cells(w.before, s.deleted.iter().copied());
        report.multi_after += two_output_cells(t.design(), s.created.iter().map(|c| c.0));
        report
            .created_ids
            .extend(s.created.iter().map(|c| (p.module, c.0)));
        report
            .deleted_ids
            .extend(s.deleted.iter().map(|i| (p.module, *i)));
        if w.hooks.armed()
            && let Some(first) = s.created.first()
        {
            for pin in t.design().pins_of(first.0) {
                t.connect(pin, None).map_err(|e| one(Diagnostic::from(e)))?;
            }
        }
        drop(splice_phase);
        if w.checks.is_some() {
            let _check = w.live.phase("check");
            // The new gates, read from the netlist as the transaction now has it, by the
            // instances the splice made, never by a name (the names of an open transaction
            // are not those of the database).
            let ids: Vec<InstId> = s.created.iter().map(|c| c.0).collect();
            afters.push(import_after(t.design(), &p.region, p.module, &ids).map_err(one)?);
        }
    }
    if let Some(o) = w.checks {
        let _check = w.live.phase("check");
        // Each region on patterns of its own, fixed by the run seed and the region number.
        let results = sc_kernel::try_map(&wave, |k, _| {
            let seed = o.seed.wrapping_add(wave[k].index as u64);
            check_region(&wave[k].region, &afters[k], &CheckOpts { seed, ..*o })
        });
        results.map_err(one)?;
    }
    Ok(())
}

/// One round of a scoped rewrite: the seeds of `rw` from the slack of the gates, the regions
/// grown from them and cut by cost, each covered (in parallel, in waves) and spliced into `t`
/// (serially, in region order), each checked by simulation before the transaction commits.
/// `snap` is the design the round reads (the state of `prov` and `st`); `t` is a transaction
/// on it. When the round spliced something, `st` is patched (an undone round calls
/// [`EngineState::pop_commit`]).
///
/// The provider is read serially for the times of each region; the covers and the region checks
/// run in parallel (`sc_kernel::try_map`, results in region order); the splices run serially in
/// region order. So the netlist is the same at any thread count. Regions are handled in waves of
/// a few times the thread count: a wave holds the scratch Bit IR of its regions only, so the
/// peak memory is the wave size times the largest region (`region_cost`), never the design.
///
/// # Errors
/// The diagnostics of the timer, the covers, the splices and the region checks.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the steps of one round, in order"
)]
pub fn rewrite_round(
    env: &Env,
    prov: &mut dyn RoundTiming,
    st: &mut EngineState,
    snap: &Snapshot,
    t: &mut sc_db::Txn<'_>,
    lib: &MatchLib,
    rw: &dyn RegionGenerator,
    opts: &MapOpts,
    region_cost: u64,
    checks: Option<&CheckOpts>,
    hooks: &dyn Hooks,
) -> Result<Planned, Vec<Diagnostic>> {
    let one = |d: Diagnostic| vec![d];
    hooks.begin_round();
    let design = &snap.design;
    let Some(lib_set) = design.libs.as_deref() else {
        return Err(one(Diagnostic::new(
            SYN0507,
            "the design holds no library set: run `lib.load` first",
        )));
    };
    let bounds_phase = env.live.phase("bounds");
    let job = &env.job;
    let slack = prov.gate_slack_ready(&st.gates, job).map_err(one)?;
    let worst = slack
        .iter()
        .copied()
        .filter(|s| s.is_finite())
        .min_by(f64::total_cmp);
    let (seeds, selector_notes) = rw.seeds(design, &st.gates, &slack, worst);
    drop(bounds_phase);
    // The regions, in module order: the components of the grown seeds, cut by cost.
    let grow_phase = env.live.phase("grow");
    let mut regions: Vec<(ModuleId, Vec<InstId>)> = Vec::new();
    let by_module: Vec<(ModuleId, Vec<InstId>)> = st
        .gates
        .iter()
        .zip(&seeds)
        .map(|((m, _), s)| (*m, s.clone()))
        .collect();
    if let Some(given) = rw.regions(design, &by_module) {
        regions = given;
    } else {
        for ((m, gates), seeds) in st.gates.iter().zip(&seeds) {
            for r in grow_with(design, gates, seeds, rw.halo(), rw.siblings()) {
                for part in split_by_cost(design, gates, &r, region_cost) {
                    regions.push((*m, part));
                }
            }
        }
    }
    drop(grow_phase);
    let mut report = ScopeReport {
        worst_slack_before_ps: worst,
        notes: selector_notes,
        ..ScopeReport::default()
    };
    report.found = u32::try_from(regions.len()).unwrap_or(u32::MAX);
    if regions.is_empty() {
        return Ok(Planned::Noop(NoopWhy::NoGate(slack.len()), report));
    }
    let mut names = Names::new(&st.names);
    let w = Wave {
        libs: lib_set,
        lib,
        opts,
        rw,
        checks,
        live: &env.live,
        before: design,
        hooks,
    };
    let size = sc_kernel::threads().max(1) * WAVE_PER_THREAD;
    let mut done = 0usize;
    while done < regions.len() {
        let end = (done + size).min(regions.len());
        // Serial (the provider needs `&mut`; the reads are small against the covers): the regions
        // are read from the netlist as it was before any splice (a region touches no gate of
        // another) and timed by the provider.
        let mut wave: Vec<Prepared> = Vec::with_capacity(end - done);
        for (at, (m, g)) in regions[done..end].iter().enumerate() {
            let import_phase = env.live.phase("import");
            let region = match import_region(design, &st.view, *m, g) {
                Ok(r) => r,
                // A region of constant gates only (`SYN0432`) or with a cell of mixed constant outputs
                // (`SYN0433`) is left as it is, and says so.
                Err(d)
                    if d.code().as_str() == crate::codes::SYN0432.as_str()
                        || d.code().as_str() == crate::codes::SYN0433.as_str() =>
                {
                    report.notes.push(d);
                    report.unreadable += 1;
                    continue;
                }
                Err(d) => return Err(one(d)),
            };
            let gate_ids: Vec<InstId> = region.region.gates.iter().map(|x| x.1).collect();
            drop(import_phase);
            let bounds_phase = env.live.phase("bounds");
            let b = prov
                .times_in(
                    &region.nets,
                    &gate_ids,
                    &region.region.leaves,
                    &region.outputs,
                    &env.job,
                )
                .map_err(one)?;
            let const_leaf = region.leaf_nets.iter().any(|&n| prov.net_is_constant(n));
            drop(bounds_phase);
            let times = ModuleTimes::from_bounds(&b);
            if times.missing > 0 {
                report.notes.push(
                    Diagnostic::new(
                        SYN0418,
                        format!(
                            "module {}: {} of {} leaves of the region have no arrival time and are taken at time 0",
                            design.name(*design.modules.name.get(m.raw())),
                            times.missing,
                            region.region.leaves.len()
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "module": design.name(*design.modules.name.get(m.raw())),
                        "missing": times.missing, "leaves": region.region.leaves.len(),
                    })),
                );
            }
            wave.push(Prepared {
                index: done + at,
                module: *m,
                region,
                times,
                const_leaf,
            });
        }
        if !wave.is_empty() {
            if checks.is_some() {
                let words = checks.map_or(0, |o| u64::from(o.sim_words));
                let nodes: u64 = wave
                    .iter()
                    .map(|p| u64::from(p.region.ir.node_count()))
                    .sum();
                env.job
                    .charge(nodes.max(1).saturating_mul(words))
                    .map_err(one)?;
            }
            run_wave(t, &w, &wave, &mut names, &mut report)?;
        }
        done = end;
    }
    report.leaf_nets.sort_unstable();
    report.leaf_nets.dedup();
    report.unchanged_ids.sort_unstable();
    report.unchanged_ids.dedup();
    if report.replaced == 0 && report.created == 0 {
        let why = if report.regions == 0 {
            NoopWhy::NoRegion
        } else {
            NoopWhy::Unchanged
        };
        return Ok(Planned::Noop(why, report));
    }
    let moved = names.moved;
    st.push_commit(design, t.design(), moved, &report)
        .map_err(one)?;
    Ok(Planned::Spliced(report))
}
