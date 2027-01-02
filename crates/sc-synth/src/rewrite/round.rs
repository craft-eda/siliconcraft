//! One round of a scoped rewrite, as the netlist target of the generic driver
//! (`craft_pass::rewrite`).
//!
//! [`NetTarget`] is the netlist side: the regions of the round, their import and timing
//! (serial, `prepare`), the splice of a cover into the transaction and the report. [`NetGen`]
//! is the generator side: the cover of one region (parallel) and the region check (parallel).
//! The layout is `Disjoint` and the seeding `WholeEachRound`: the regions share no gate, so
//! the splices go in region order and the netlist is the same at any thread count.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, ModuleId, NetId};
use craft_core::names::NameLookup;
use craft_db::Snapshot;
use craft_kernel::Env;
use craft_pass::rewrite::{
    Fail, Gain, Generator, Layout, Phases, Priority, RoundCfg, Seeding, Target, run_round,
};
use sc_check::CheckOpts;

use super::generator::{Covered, RemapGenerator, Rewritten};
use super::hooks::Hooks;
use super::report::{NoopWhy, Planned, ScopeReport};
use super::state::{EngineState, Names};
use crate::codes::{SYN0418, SYN0437, SYN0507};
use crate::map::decompose::Form;
use crate::net_region::{
    NetRegion, check_region, cover_is_current, grow_with, import_after, import_region_with,
    split_by_cost,
};
use crate::timing::region_times;
use crate::{MapOpts, MatchLib, ModuleTimes, RegionCover, no_buffer, splice};

/// One region of a module, read and timed, ready to cover.
pub(super) struct Prepared {
    /// The place of the region in the plan, for its patterns.
    index: usize,
    module: ModuleId,
    region: NetRegion,
    times: ModuleTimes,
    /// Whether a leaf of the region is a constant net of the timer (the gates around such nets
    /// are out of the plan, so this is a guard).
    const_leaf: bool,
}

/// What the round holds besides the regions: the references that the target and the generator
/// share.
#[derive(Clone, Copy)]
struct Wave<'a> {
    libs: &'a craft_db::LibSet,
    lib: &'a MatchLib,
    opts: &'a MapOpts,
    rw: &'a RemapGenerator<'a>,
    /// The doublings of the critical band (`Rounds::widened`).
    widened: u32,
    checks: Option<&'a CheckOpts>,
    live: &'a craft_api::live::Live,
    before: &'a craft_db::Design,
    hooks: &'a Hooks,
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
fn region_area(
    d: &craft_db::Design,
    libs: &craft_db::LibSet,
    gates: &[(craft_bit::Lit, InstId)],
) -> f64 {
    let ids: BTreeSet<InstId> = gates.iter().map(|g| g.1).collect();
    ids.into_iter()
        .map(|i| match *d.insts.master.get(i.raw()) {
            craft_db::MasterRef::LibCell(c) => libs.master(c).area_um2.unwrap_or(0.0),
            craft_db::MasterRef::Module(_) => 0.0,
        })
        .sum()
}

/// The cells of the design `d` that have two outputs among `insts`.
fn two_output_cells(d: &craft_db::Design, insts: impl Iterator<Item = InstId>) -> u32 {
    let Some(libs) = d.libs.as_deref() else {
        return 0;
    };
    let n = insts
        .filter(|i| {
            matches!(*d.insts.master.get(i.raw()), craft_db::MasterRef::LibCell(c)
                if libs.master(c).pins.iter()
                    .filter(|p| p.direction == craft_db::library::PinDirection::Output).count() > 1)
        })
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// What a splice leaves for its check: the new gates of the region, read back from the
/// transaction (only when the round checks).
pub(super) struct Spliced {
    after: Option<NetRegion>,
}

/// The netlist as the target of a round: see the module.
pub(super) struct NetTarget<'a, 'b> {
    w: Wave<'a>,
    env: &'a Env,
    prov: &'a mut dyn sc_timing::RegionTimer,
    st: &'a EngineState,
    t: &'a mut craft_db::Txn<'b>,
    names: Names<'a>,
    report: ScopeReport,
    region_cost: u64,
    slack_len: usize,
    regions: Vec<(ModuleId, Vec<InstId>)>,
    /// The slack a cell with two outputs and one drive must leave in the covers of this round
    /// (`Seeds::group_margin`), set by the plan.
    group_margin: Option<crate::GroupMargin>,
}

impl NetTarget<'_, '_> {
    /// The seeds of the round from the slack of the gates and the regions grown from them, cut
    /// by cost, in module order. Serial: the timer is read here.
    fn plan(&mut self) -> Result<(), Fail> {
        let one = |d: Diagnostic| vec![d];
        let (env, design, rw) = (self.env, self.w.before, self.w.rw);
        let bounds_phase = env.live.phase("bounds");
        let st = self.st;
        let outs: Vec<&[NetId]> = st
            .gates
            .iter()
            .flat_map(|(_, g)| g.iter().map(|x| x.outputs.as_slice()))
            .collect();
        let slack = self.prov.inst_slack(&outs, &env.job).map_err(one)?;
        let worst = slack
            .iter()
            .copied()
            .filter(|s| s.is_finite())
            .min_by(f64::total_cmp);
        // The delay of the worst path, which the epsilon of the band is a share of: one walk
        // of one path, and only when a band is read (a worst slack below zero).
        let path = if self.w.hooks.band_of_slack() {
            worst.map(f64::abs)
        } else if worst.is_some_and(|w| w < 0.0) {
            // A gate slack below zero is the slack of an endpoint, so the timer has a worst
            // path: no band is ever read without one.
            let Some(path) = self.prov.worst_path_delay_ps().map_err(one)? else {
                return Err(one(Diagnostic::new(
                    sc_timing::codes::INVARIANT,
                    "a gate has a slack below zero and the timer has no worst path",
                )));
            };
            Some(path)
        } else {
            None
        };
        let super::generator::Seeds {
            modules: seeds,
            notes: selector_notes,
            group_margin,
        } = rw.seeds(
            design,
            &st.gates,
            &slack,
            (worst, path),
            self.w.widened,
            self.w.lib,
        );
        self.group_margin = group_margin;
        drop(bounds_phase);
        // The regions, in module order: the components of the grown seeds, cut by cost.
        let grow_phase = env.live.phase("grow");
        let mut regions: Vec<(ModuleId, Vec<InstId>)> = Vec::new();
        for ((m, gates), seeds) in st.gates.iter().zip(&seeds) {
            for r in grow_with(design, gates, seeds, rw.halo(), rw.siblings()) {
                for part in split_by_cost(design, gates, &r, self.region_cost) {
                    regions.push((*m, part));
                }
            }
        }
        drop(grow_phase);
        self.report = ScopeReport {
            worst_slack_before_ps: worst,
            notes: selector_notes,
            ..ScopeReport::default()
        };
        self.report.found = u32::try_from(regions.len()).unwrap_or(u32::MAX);
        self.slack_len = slack.len();
        self.regions = regions;
        Ok(())
    }

    /// Reads region `index` from the netlist as it was before any splice (a region touches no
    /// gate of another) and times it with the timer view. `None` for a region that cannot be read
    /// (`SYN0432`, `SYN0433`): it is left as it is and says so.
    fn prepare_one(&mut self, index: usize) -> Result<Option<Prepared>, Fail> {
        let one = |d: Diagnostic| vec![d];
        let (env, design) = (self.env, self.w.before);
        let (m, g) = &self.regions[index];
        let import_phase = env.live.phase("import");
        let region = match import_region_with(design, &self.st.view, *m, g, &self.st.rule()) {
            Ok(r) => r,
            // A region of constant gates only (`SYN0432`) or with a cell of mixed constant
            // outputs (`SYN0433`) is left as it is, and says so.
            Err(d)
                if d.code().as_str() == crate::codes::SYN0432.as_str()
                    || d.code().as_str() == crate::codes::SYN0433.as_str() =>
            {
                self.report.notes.push(d);
                self.report.unreadable += 1;
                return Ok(None);
            }
            Err(d) => return Err(one(d)),
        };
        drop(import_phase);
        let bounds_phase = env.live.phase("bounds");
        let times = region_times(self.prov, &region, &env.job).map_err(one)?;
        let const_leaf = region.leaf_nets.iter().any(|&n| self.prov.is_constant(n));
        drop(bounds_phase);
        if times.missing > 0 {
            self.report.notes.push(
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
        Ok(Some(Prepared {
            index,
            module: *m,
            region,
            times,
            const_leaf,
        }))
    }
}

impl NetTarget<'_, '_> {
    /// Notes and counts region `p`, which is left as it is because no usable cell covers a node
    /// of it: `d` is the diagnostic of its cover (`SYN0437`). Nothing is spliced.
    fn leave_uncovered(&mut self, p: &Prepared, d: &Diagnostic) -> Option<Spliced> {
        let name = self
            .t
            .name(*self.t.design().modules.name.get(p.module.raw()))
            .to_owned();
        self.report.notes.push(
            Diagnostic::new(
                SYN0437,
                format!(
                    "module {name}: the region is left as it is: no usable cell covers its logic ({}: {})",
                    d.code().as_str(),
                    d.message
                ),
            )
            .with_payload(serde_json::json!({ "module": name, "cover": d.code().as_str() })),
        );
        self.report.uncovered += 1;
        None
    }
}

impl Target for NetTarget<'_, '_> {
    type Site = usize;
    type Window = Prepared;
    type Replacement = Rewritten;
    type Spliced = Spliced;

    /// Serial (the timer view needs `&mut`; the reads are small against the covers).
    fn prepare(&mut self, _first: usize, sites: &[usize]) -> Result<Vec<Option<Prepared>>, Fail> {
        let mut wave: Vec<Option<Prepared>> = Vec::with_capacity(sites.len());
        for &i in sites {
            wave.push(self.prepare_one(i)?);
        }
        if let Some(o) = self.w.checks {
            let words = u64::from(o.sim_words);
            let nodes: u64 = wave
                .iter()
                .flatten()
                .map(|p| u64::from(p.region.ir.node_count()))
                .sum();
            if wave.iter().any(Option::is_some) {
                self.env
                    .job
                    .charge(nodes.max(1).saturating_mul(words))
                    .map_err(|d| vec![d])?;
            }
        }
        Ok(wave)
    }

    /// Classifies the cover of `p` and splices it. A region whose cover is the cells it has,
    /// or reads a constant, is left as it is and counted.
    fn splice(&mut self, p: &Prepared, c: Rewritten) -> Result<Option<Spliced>, Fail> {
        let one = |d: Diagnostic| vec![d];
        let w = self.w;
        // A region with a node no usable cell covers is left as it is, and says so.
        let c = match c {
            Rewritten::Covered(c) => c,
            Rewritten::Uncovered(d) => return Ok(self.leave_uncovered(p, &d)),
        };
        // The form the cover was made for: the region, or its arrival-driven form. The gates
        // deleted, the leaves and the output nets are the same in both.
        self.report.form_uncovered += u32::from(c.form_uncovered);
        let Covered { cover: c, form, .. } = c;
        // The buffer of the cover's cells is looked up once. A region whose cover needs a buffer
        // for an output and finds none is left as it is, and says so.
        let buffer = w.lib.buffer();
        if buffer.is_none() && !c.feeds.is_empty() {
            let name = self
                .t
                .name(*self.t.design().modules.name.get(p.module.raw()))
                .to_owned();
            self.report.notes.push(no_buffer(&name, c.feeds.len()));
            self.report.no_buffer += 1;
            return Ok(None);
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
            self.report.constant_left += 1;
            self.report.constant_cover += u32::from(const_cover);
            return Ok(None);
        }
        self.report.regions += 1;
        self.report
            .leaf_nets
            .extend(p.region.leaf_nets.iter().copied());
        // A decomposed cover won against the cover of the cells the region has, so it is not them.
        if form.is_none() && cover_is_current(w.before, &p.region, &c) {
            self.report.unchanged += 1;
            self.report
                .unchanged_ids
                .extend(p.region.region.gates.iter().map(|g| g.1));
            return Ok(None);
        }
        // A rewrite that only shrinks never makes a region bigger: a cover with at least the
        // area of the cells it replaces (and the buffers of its feeds) leaves the region as it
        // is.
        if w.rw.shrink_only() && !shrinks(&w, p, &c, buffer) {
            self.report.skipped_larger += 1;
            return Ok(None);
        }
        self.report.spliced += 1;
        let splice_phase = w.live.phase("splice");
        let next = self.names.next(p.module);
        let (ir, nets, region, outputs) = match form.as_deref() {
            Some(f) => (&f.ir, &f.nets, &f.region, &f.outputs),
            None => (
                &p.region.ir,
                &p.region.nets,
                &p.region.region,
                &p.region.outputs,
            ),
        };
        self.report.decomposed += u32::from(form.is_some());
        self.report.sop_balanced += u32::from(form.as_deref().is_some_and(|f| f.form == Form::Sop));
        let s = splice(
            ir,
            self.t,
            w.libs,
            buffer,
            nets,
            region,
            outputs,
            &c,
            &p.region.scope_ids,
            next,
        )
        .map_err(one)?;
        let report = &mut self.report;
        report.count_splice(&p.region, s.created.len(), s.deleted.len());
        report.relaxed += c.timing.as_ref().map_or(0, |x| x.relaxed);
        report.multi_before += two_output_cells(w.before, s.deleted.iter().copied());
        report.multi_after += two_output_cells(self.t.design(), s.created.iter().map(|c| c.0));
        report
            .created_ids
            .extend(s.created.iter().map(|c| (p.module, c.0)));
        report
            .deleted_ids
            .extend(s.deleted.iter().map(|i| (p.module, *i)));
        if w.hooks.armed()
            && let Some(first) = s.created.first()
        {
            for pin in self.t.design().pins_of(first.0) {
                self.t
                    .connect(pin, None)
                    .map_err(|e| one(Diagnostic::from(e)))?;
            }
        }
        drop(splice_phase);
        let after = if w.checks.is_some() {
            let _check = w.live.phase("check");
            // The new gates, read from the netlist as the transaction now has it, by the
            // instances the splice made, never by a name (the names of an open transaction
            // are not those of the database).
            let ids: Vec<InstId> = s.created.iter().map(|c| c.0).collect();
            Some(import_after(self.t.design(), &p.region, p.module, &ids).map_err(one)?)
        } else {
            None
        };
        Ok(Some(Spliced { after }))
    }
}

/// The generator side of the netlist target: the cover of a region and the check of its splice.
pub(super) struct NetGen<'a> {
    w: Wave<'a>,
}

impl<'a, 'b> Generator<NetTarget<'a, 'b>> for NetGen<'_> {
    fn layout(&self) -> Layout {
        Layout::Disjoint
    }

    fn seeding(&self) -> Seeding {
        Seeding::WholeEachRound
    }

    fn phases(&self) -> Phases {
        Phases {
            rewrite: "cover",
            check: "check",
        }
    }

    fn checks(&self) -> bool {
        self.w.checks.is_some()
    }

    fn seeds(
        &self,
        t: &mut NetTarget<'a, 'b>,
        _dirty: Option<&[usize]>,
    ) -> Result<Vec<(usize, Priority)>, Fail> {
        t.plan()?;
        Ok((0..t.regions.len()).map(|i| (i, Priority(0))).collect())
    }

    fn rewrite(
        &self,
        t: &NetTarget<'a, 'b>,
        p: &Prepared,
    ) -> Result<Option<(Rewritten, Gain)>, Diagnostic> {
        let w = &self.w;
        w.rw.rewrite(&p.region, &p.times, w.lib, w.opts, t.group_margin)
            .map(|c| Some((c, Gain(0))))
    }

    fn check(&self, p: &Prepared, s: &Spliced) -> Result<(), Diagnostic> {
        let (Some(o), Some(after)) = (self.w.checks, s.after.as_ref()) else {
            return Ok(());
        };
        // Each region on patterns of its own, fixed by the run seed and the region number.
        let seed = o.seed.wrapping_add(p.index as u64);
        check_region(&p.region, after, &CheckOpts { seed, ..*o })
    }
}

/// One round of a scoped rewrite: the seeds of `rw` from the slack of the gates, the regions
/// grown from them and cut by cost, each covered (in parallel, in waves) and spliced into `t`
/// (serially, in region order), each checked by simulation before the transaction commits.
/// `snap` is the design the round reads (the state of `prov` and `st`); `t` is a transaction
/// on it. When the round spliced something, `st` is patched (a mark that is taken back, with the
/// hooks of `st`, undoes it). The critical band of `rw` is doubled `widened` times.
///
/// The timer view is read serially for the times of each region; the covers and the region checks
/// run in parallel (`craft_kernel::try_map`, results in region order); the splices run serially in
/// region order. So the netlist is the same at any thread count. Regions are handled in waves of
/// a few times the thread count: a wave holds the scratch Bit IR of its regions only, so the
/// peak memory is the wave size times the largest region (`region_cost`), never the design.
///
/// # Errors
/// The diagnostics of the timer, the covers, the splices and the region checks.
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs of one round; the driver takes them as it finds them"
)]
pub(super) fn rewrite_round(
    env: &Env,
    prov: &mut dyn sc_timing::RegionTimer,
    st: &mut EngineState,
    snap: &Snapshot,
    t: &mut craft_db::Txn<'_>,
    lib: &MatchLib,
    rw: &RemapGenerator<'_>,
    opts: &MapOpts,
    (region_cost, widened): (u64, u32),
    checks: Option<&CheckOpts>,
    hooks: &Hooks,
) -> Result<Planned, Vec<Diagnostic>> {
    let design = &snap.design;
    let Some(lib_set) = design.libs.as_deref() else {
        return Err(vec![Diagnostic::new(
            SYN0507,
            "the design holds no library set: run `lib.load` first",
        )]);
    };
    let wave = Wave {
        libs: lib_set,
        lib,
        opts,
        rw,
        widened,
        checks,
        live: &env.live,
        before: design,
        hooks,
    };
    let (report, moved) = {
        let mut target = NetTarget {
            w: wave,
            env,
            prov,
            st: &*st,
            t,
            names: Names::new(&st.names),
            report: ScopeReport::default(),
            region_cost,
            slack_len: 0,
            group_margin: None,
            regions: Vec::new(),
        };
        run_round(
            &mut target,
            &NetGen { w: wave },
            &env.live,
            None,
            &RoundCfg::default(),
        )?;
        if target.regions.is_empty() {
            return Ok(Planned::Noop(
                NoopWhy::NoGate(target.slack_len),
                target.report,
            ));
        }
        (target.report, target.names.moved)
    };
    let mut report = report;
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
    st.push_commit(design, t.design(), moved, &report)
        .map_err(|d| vec![d])?;
    Ok(Planned::Spliced(report))
}
