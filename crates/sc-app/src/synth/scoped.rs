//! Scoped rewrites of the netlist: `synth.map` with `map.scope = critical | noncritical` and the
//! round loop of `opt.remap_timing`. The regions are read from the netlist as it is now
//! (`sc_synth::net_region`), covered apart under the provider's times and spliced into the
//! netlist in one transaction, each region checked by simulation before the transaction
//! commits ([`rewrite_round`]). The two users of a round are [`super::rewrite::CriticalRemap`]
//! and [`super::rewrite::AreaRemap`].
//!
use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_bit::BitIr;
use sc_check::CheckOpts;
use sc_core::id::{InstId, ModuleId, NetId};
use sc_core::names::NameLookup;
use sc_db::Snapshot;
use sc_kernel::Env;
use sc_synth::codes::{SYN0418, SYN0507};
use sc_synth::net_region::{
    GateInst, NetRegion, NetView, check_region, cover_is_current, design_gates, gate_inst, grow,
    import_after, import_region, split_by_cost,
};
use sc_synth::timing::{BufferedWire, WireModel, wire_model};
use sc_synth::{
    CellLine, CutRank, DelayMode, LitNets, MapKnobs, MapOpts, MatchLib, ModuleTimes, ProviderKnobs,
    RegionCover, RegionRun, Relax, next_names, no_buffer, splice,
};

use super::provider::NetlistTiming;
use super::rewrite::{AreaRemap, CriticalRemap, RegionRewrite, Selector};

/// The regions of a wave, as a multiple of the thread count: enough that work stealing has
/// many small tasks, few enough that a wave stays small.
const WAVE_PER_THREAD: usize = 4;

/// What a scoped round did.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ScopeReport {
    /// The regions covered: spliced or left as they are because the cover is their cells.
    pub regions: u32,
    /// The gates the regions replaced.
    pub replaced: u32,
    /// The gates the splices made.
    pub created: u32,
    /// The outputs of the region covers relaxed to their delay-optimal arrival.
    pub relaxed: u32,
    /// The regions whose cover equals their cells: not spliced.
    pub unchanged: u32,
    /// The regions left as they are because they touch a constant.
    pub constant_left: u32,
    /// Cells with two outputs in the regions before the splices.
    pub multi_before: u32,
    /// Cells with two outputs the splices made.
    pub multi_after: u32,
    /// The cells whose master the sizing of the round changed.
    pub resized: u32,
    /// The worst gate slack before the round, in ps.
    pub worst_slack_before_ps: Option<f64>,
    /// The notes of the planning, in region order.
    pub notes: Vec<Diagnostic>,
    /// The instances the splices made, with their module.
    pub created_ids: Vec<(ModuleId, InstId)>,
    /// The instances the splices deleted, with their module.
    pub deleted_ids: Vec<(ModuleId, InstId)>,
    /// The leaf nets of the regions covered, ascending.
    pub leaf_nets: Vec<NetId>,
    /// The instances of the regions left as they are because their cover is their cells,
    /// ascending.
    pub unchanged_ids: Vec<InstId>,
}

impl ScopeReport {
    /// The two-output cells the splices took out net of those they made.
    pub(crate) fn multi_output_replaced(&self) -> u32 {
        self.multi_before.saturating_sub(self.multi_after)
    }
}

/// Why a round made no change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoopWhy {
    /// No gate is in the scope (of this many gates).
    NoGate(usize),
    /// No region could be read, or every region touches a constant.
    NoRegion,
    /// Every region has the cells its cover gives.
    Unchanged,
}

/// The outcome of [`rewrite_round`]: the transaction to commit, or nothing to do.
#[allow(clippy::large_enum_variant, reason = "one value per round")]
pub(crate) enum Planned {
    /// Nothing to remap: why, and what was looked at.
    Noop(NoopWhy, ScopeReport),
    /// The splices are in the transaction; the report says what they did.
    Spliced(ScopeReport),
}

/// A provider on the netlist of `snap`.
pub(crate) fn provider(env: &mut Env, snap: &Snapshot) -> Result<NetlistTiming, Diagnostic> {
    let pk = ProviderKnobs::from_values(&env.knobs)?;
    #[allow(
        clippy::expect_used,
        reason = "the knob registry keeps synth.provider.delay and .wire to their values"
    )]
    let (delay, wire) = (
        DelayMode::from_knob(&pk.delay).expect("a delay mode of the knob"),
        wire_model(&pk.wire).expect("a wire model of the knob"),
    );
    super::provider::build_provider(env, snap, LitNets::default(), delay, wire)
}

/// `wire` with the buffered-net model of `timing.buffered` on top, as the timer of the provider
/// has it.
fn buffered_wire(
    env: &Env,
    libs: &sc_db::LibSet,
    wire: Box<dyn WireModel>,
) -> Result<Box<dyn WireModel>, Diagnostic> {
    let tk = sc_timing::TimingKnobs::from_values(&env.knobs)?;
    let wk = sc_timing::WireKnobs::from_values(&env.knobs)?;
    Ok(
        match crate::timing::buffered::of_knobs(env, libs, &tk, &wk)? {
            Some((b, _)) => Box::new(BufferedWire::new(wire, b.model)),
            None => wire,
        },
    )
}

/// The leaf names of the cells the RTL instantiates, in any module of `bit`: such a cell stays
/// whatever its name. Over-excluding by leaf name is safe: a gate is left out of a region.
pub(crate) fn fixed_names(bit: &BitIr) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for m in bit.modules() {
        for c in bit.cells_of(m) {
            let name = bit.str(bit.cell_name(c));
            out.insert(name.rsplit('/').next().unwrap_or(name).to_owned());
        }
    }
    out
}

/// The slack of each gate of `gates`: the least over its output nets (NaN for a gate none of
/// whose nets the timer knows).
fn gate_slacks(
    prov: &mut NetlistTiming,
    gates: &[GateInst],
    job: &sc_kernel::Job,
) -> Result<Vec<f64>, Diagnostic> {
    let nets: Vec<NetId> = gates
        .iter()
        .flat_map(|g| g.outputs.iter().copied())
        .collect();
    let slack = prov.net_slack(&nets, job)?;
    let mut at = 0;
    let mut out = Vec::with_capacity(gates.len());
    for g in gates {
        let mut s = f64::NAN;
        for &x in &slack[at..at + g.outputs.len()] {
            if !x.is_nan() && (s.is_nan() || x < s) {
                s = x;
            }
        }
        at += g.outputs.len();
        out.push(s);
    }
    Ok(out)
}

/// The least finite slack of the gates of the design, in ps.
pub(crate) fn worst_gate_slack(
    prov: &mut NetlistTiming,
    d: &sc_db::Design,
    fixed: &BTreeSet<String>,
    job: &sc_kernel::Job,
) -> Result<Option<f64>, Diagnostic> {
    let mut worst: Option<f64> = None;
    for (_, gates) in design_gates(d, fixed)? {
        for s in gate_slacks(prov, &gates, job)? {
            if s.is_finite() {
                worst = Some(worst.map_or(s, |w: f64| w.min(s)));
            }
        }
    }
    Ok(worst)
}

/// The gates of each module, ascending by module and instance.
type Gates = Vec<(ModuleId, Vec<GateInst>)>;

/// What carries across rounds of a loop: the gates of each module, the net view and the next
/// names. A round patches each from the instances it created and deleted; the patch of a round
/// is a layer over the state before it ([`RoundState::undo_round`] takes it off), so a loop
/// never reads the design again.
///
/// Work and memory: the gate list of a module is made again once per round (a copy of the list,
/// serial, of the order of the parallel slack read that the round makes over the same gates);
/// the net view takes one layer of the touched nets; the names are one counter per module.
pub(crate) struct RoundState {
    gates: Gates,
    view: NetView,
    names: BTreeMap<u32, u32>,
    fixed: BTreeSet<String>,
    saved: Vec<(Gates, BTreeMap<u32, u32>)>,
}

impl RoundState {
    /// The state of `d`: one pass over the instances and the pins.
    ///
    /// # Errors
    /// The errors of `design_gates`.
    pub(crate) fn new(
        d: &sc_db::Design,
        fixed: BTreeSet<String>,
    ) -> Result<RoundState, Diagnostic> {
        Ok(RoundState {
            gates: design_gates(d, &fixed)?,
            view: NetView::new(d),
            names: next_names(d),
            fixed,
            saved: Vec::new(),
        })
    }

    /// The net view after the rounds so far.
    pub(crate) fn view(&self) -> &NetView {
        &self.view
    }

    /// Whether `i` is a gate of module `m`.
    pub(crate) fn is_gate(&self, i: InstId) -> bool {
        self.gates
            .iter()
            .any(|(_, g)| g.binary_search_by_key(&i.raw(), |x| x.inst.raw()).is_ok())
    }

    /// Takes the newest round off: gates, view and names are as they were before it.
    pub(crate) fn undo_round(&mut self) {
        if let Some((gates, names)) = self.saved.pop() {
            self.gates = gates;
            self.names = names;
            self.view.pop_layer();
        }
    }

    /// Patches the state by a round that spliced `report` into `after` (the design of the open
    /// transaction), from `before` (the design the round read).
    fn patch(
        &mut self,
        before: &sc_db::Design,
        after: &sc_db::Design,
        names_before: BTreeMap<u32, u32>,
        report: &ScopeReport,
    ) -> Result<(), Diagnostic> {
        let deleted: BTreeSet<u32> = report.deleted_ids.iter().map(|x| x.1.raw()).collect();
        let mut by_module: BTreeMap<u32, Vec<GateInst>> = self
            .gates
            .iter()
            .map(|(m, g)| {
                (
                    m.raw(),
                    g.iter()
                        .filter(|x| !deleted.contains(&x.inst.raw()))
                        .cloned()
                        .collect(),
                )
            })
            .collect();
        for &(m, i) in &report.created_ids {
            if let Some(g) = gate_inst(after, i, &self.fixed)? {
                by_module.entry(m.raw()).or_default().push(g);
            }
        }
        for g in by_module.values_mut() {
            g.sort_by_key(|x| x.inst.raw());
        }
        let new: Vec<(ModuleId, Vec<GateInst>)> = by_module
            .into_iter()
            .filter(|(_, g)| !g.is_empty())
            .map(|(m, g)| (ModuleId::new(m), g))
            .collect();
        let mut touched: BTreeSet<NetId> = BTreeSet::new();
        for &(_, i) in &report.deleted_ids {
            touched.extend(
                before
                    .pins_of(i)
                    .iter()
                    .filter_map(|p| *before.pins.net.get(p.raw())),
            );
        }
        let created: Vec<InstId> = report.created_ids.iter().map(|x| x.1).collect();
        for &i in &created {
            touched.extend(
                after
                    .pins_of(i)
                    .iter()
                    .filter_map(|p| *after.pins.net.get(p.raw())),
            );
        }
        let touched: Vec<NetId> = touched.into_iter().collect();
        self.view.push_layer(after, &created, &touched);
        let old = std::mem::replace(&mut self.gates, new);
        self.saved.push((old, names_before));
        Ok(())
    }
}

/// One region of a module, read and timed, ready to cover.
struct Prepared {
    /// The place of the region in the plan, for its patterns.
    index: usize,
    module: ModuleId,
    region: NetRegion,
    times: ModuleTimes,
    /// Whether a leaf of the region is a constant net of the timer.
    const_leaf: bool,
}

/// What a wave of the plan holds besides the regions.
struct Wave<'a> {
    libs: &'a sc_db::LibSet,
    lib: &'a MatchLib,
    opts: MapOpts,
    rw: &'a dyn RegionRewrite,
    checks: Option<&'a CheckOpts>,
    live: &'a sc_api::live::Live,
    before: &'a sc_db::Design,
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
/// whose cover is the cells it has, or that touches a constant, is left as it is and counted.
fn run_wave(
    t: &mut sc_db::Txn<'_>,
    w: &Wave<'_>,
    wave: &[Prepared],
    names: &mut BTreeMap<u32, u32>,
    report: &mut ScopeReport,
) -> Result<(), Vec<Diagnostic>> {
    let one = |d: Diagnostic| vec![d];
    let cover_phase = w.live.phase("cover");
    let covers: Vec<RegionCover> = sc_kernel::try_map(wave, |_, p| {
        w.rw.rewrite(&p.region, &p.times, w.lib, w.opts)
    })
    .map_err(one)?;
    drop(cover_phase);
    // The buffer of the cover's cells is looked up once. A region whose cover needs a buffer
    // for an output and finds none is left as it is, and says so.
    let buffer = w.lib.buffer();
    let mut kept: Vec<(&Prepared, &RegionCover)> = Vec::with_capacity(wave.len());
    for (p, c) in wave.iter().zip(&covers) {
        if buffer.is_none() && !c.feeds.is_empty() {
            let name = t
                .name(*t.design().modules.name.get(p.module.raw()))
                .to_owned();
            report.notes.push(no_buffer(&name, c.feeds.len()));
            continue;
        }
        // A cover that drives an output from a constant or reads one, and a region that reads
        // a constant net of the timer, is left to the logic optimisation: an edit there makes
        // the timer build again.
        let const_cover = c
            .gates
            .iter()
            .any(|g| g.inputs.iter().any(|l| l.node().raw() == 0))
            || c.feeds.iter().any(|(_, s)| s.node().raw() == 0);
        if p.const_leaf || const_cover {
            report.constant_left += 1;
            continue;
        }
        report.regions += 1;
        report.leaf_nets.extend(p.region.leaf_nets.iter().copied());
        if cover_is_current(w.before, &p.region, c) {
            report.unchanged += 1;
            report
                .unchanged_ids
                .extend(p.region.region.gates.iter().map(|g| g.1));
            continue;
        }
        kept.push((p, c));
    }
    let wave: Vec<&Prepared> = kept.iter().map(|k| k.0).collect();
    let mut afters: Vec<NetRegion> = Vec::new();
    for &(p, c) in &kept {
        let splice_phase = w.live.phase("splice");
        let next = names.entry(p.module.raw()).or_insert(0);
        let s = splice(
            &p.region.ir,
            t,
            w.libs,
            buffer,
            &p.region.nets,
            &p.region.region,
            &p.region.outputs,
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
        if super::scoped_hook::armed()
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

/// The slack of each gate of the design, in module order and then instance order: the least
/// over its output nets (NaN for a gate none of whose nets the timer knows). One read of the
/// timer (`net_slack_ready`, in parallel).
fn round_slacks(
    prov: &mut NetlistTiming,
    by_module: &[(ModuleId, Vec<GateInst>)],
    job: &sc_kernel::Job,
) -> Result<Vec<f64>, Diagnostic> {
    let nets: Vec<NetId> = by_module
        .iter()
        .flat_map(|(_, g)| g.iter().flat_map(|x| x.outputs.iter().copied()))
        .collect();
    let slack = prov.net_slack_ready(&nets, job)?;
    let mut at = 0;
    let mut out = Vec::new();
    for (_, g) in by_module {
        for x in g {
            let mut s = f64::NAN;
            for &v in &slack[at..at + x.outputs.len()] {
                if !v.is_nan() && (s.is_nan() || v < s) {
                    s = v;
                }
            }
            at += x.outputs.len();
            out.push(s);
        }
    }
    Ok(out)
}

/// One round of a scoped rewrite: the seeds of `rw` from the slack of the gates, the regions
/// grown from them and cut by cost, each covered (in parallel, in waves) and spliced into `t`
/// (serially, in region order), each checked by simulation before the transaction commits.
/// `snap` is the design the round reads (the state of `prov` and `st`); `t` is a transaction
/// on it. When the round spliced something, `st` is patched (an undone round calls
/// [`RoundState::undo_round`]).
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
pub(crate) fn rewrite_round(
    env: &mut Env,
    prov: &mut NetlistTiming,
    st: &mut RoundState,
    snap: &Snapshot,
    t: &mut sc_db::Txn<'_>,
    lib: &MatchLib,
    rw: &dyn RegionRewrite,
    opts: MapOpts,
    region_cost: u64,
    checks: Option<&CheckOpts>,
) -> Result<Planned, Vec<Diagnostic>> {
    let one = |d: Diagnostic| vec![d];
    super::scoped_hook::begin_round();
    let design = &snap.design;
    let Some(lib_set) = design.libs.as_deref() else {
        return Err(one(Diagnostic::new(
            SYN0507,
            "the design holds no library set: run `lib.load` first",
        )));
    };
    let bounds_phase = env.live.phase("bounds");
    let job = &env.job;
    let slack = round_slacks(prov, &st.gates, job).map_err(one)?;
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
    for ((m, gates), seeds) in st.gates.iter().zip(&seeds) {
        for r in grow(design, gates, seeds, rw.halo()) {
            for part in split_by_cost(design, gates, &r, region_cost) {
                regions.push((*m, part));
            }
        }
    }
    drop(grow_phase);
    let mut report = ScopeReport {
        worst_slack_before_ps: worst,
        notes: selector_notes,
        ..ScopeReport::default()
    };
    if regions.is_empty() {
        return Ok(Planned::Noop(NoopWhy::NoGate(slack.len()), report));
    }
    let mut names = st.names.clone();
    let names_before = st.names.clone();
    let w = Wave {
        libs: lib_set,
        lib,
        opts,
        rw,
        checks,
        live: &env.live,
        before: design,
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
                // A region whose nets cannot be told apart is left as it is, and says so.
                Err(d) if d.code().as_str() == sc_synth::codes::SYN0430.as_str() => {
                    report.notes.push(d);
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
    st.names = names;
    st.patch(design, t.design(), names_before, &report)
        .map_err(one)?;
    Ok(Planned::Spliced(report))
}

/// `synth.map` with `map.scope = critical | noncritical`: one round of [`rewrite_round`] with
/// the rewrite the scope names, on a provider and a state made for this command.
///
/// # Errors
/// As [`rewrite_round`], and the errors of the provider.
#[allow(
    clippy::too_many_arguments,
    reason = "the steps of one scoped map, in order"
)]
pub(crate) fn plan(
    env: &mut Env,
    snap: &Snapshot,
    t: &mut sc_db::Txn<'_>,
    bit: &BitIr,
    lib: &MatchLib,
    map: &MapKnobs,
    opts: MapOpts,
    checks: Option<&CheckOpts>,
) -> Result<Planned, Vec<Diagnostic>> {
    let one = |d: Diagnostic| vec![d];
    let design = &snap.design;
    let Some(lib_set) = design.libs.as_deref() else {
        return Err(one(Diagnostic::new(
            SYN0507,
            "the design holds no library set: run `lib.load` first",
        )));
    };
    let gates_phase = env.live.phase("region_gates");
    let mut st = RoundState::new(design, fixed_names(bit)).map_err(one)?;
    drop(gates_phase);
    let bounds_phase = env.live.phase("bounds");
    let mut prov = provider(env, snap).map_err(one)?;
    drop(bounds_phase);
    let pk = ProviderKnobs::from_values(&env.knobs).map_err(one)?;
    #[allow(
        clippy::expect_used,
        reason = "the knob registry keeps synth.provider.wire to its values"
    )]
    let wire = buffered_wire(
        env,
        lib_set,
        wire_model(&pk.wire).expect("a wire model of the knob"),
    )
    .map_err(one)?;
    let model = CellLine::new(lib_set, lib, map.gain, map.fanout_term);
    let crit = map.scope == "critical";
    let run = RegionRun {
        model: &model,
        wire: &*wire,
        rank: CutRank::Arrival { area_slot: true },
        relax: if map.relax == "worst" {
            Relax::Worst
        } else {
            Relax::PerOutput
        },
        // Only a critical remap chooses between cells with two outputs and single-output cells;
        // the area recovery never takes one.
        groups: crit && opts.multi_output,
    };
    // The epsilon of `wns_range` is the measured error of the timer of the model of this step;
    // no step measures one yet, so `map.critical_range` applies (notes `SYN0461`, `SYN0465`).
    let select = Selector {
        mode: map.critical.clone(),
        slack_ps: map.critical_slack,
        percent: map.critical_percent,
        range: map.critical_range,
        range_given: env.knobs.is_given("map.critical_range"),
        model: pk.delay.clone(),
        measured: None,
    };
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "the knob registry keeps map.scope_halo in 0..=8 and map.region_cost above 0"
    )]
    let (halo, bound) = (map.scope_halo as u32, map.region_cost as u64);
    let critical = CriticalRemap {
        run,
        select: select.clone(),
        halo,
    };
    let area = AreaRemap {
        run,
        select,
        only: None,
    };
    let rw: &dyn RegionRewrite = if crit { &critical } else { &area };
    rewrite_round(
        env, &mut prov, &mut st, snap, t, lib, rw, opts, bound, checks,
    )
}

#[cfg(test)]
mod tests {
    use super::fixed_names;
    use sc_bit::BitIr;
    use sc_core::id::LibCellId;

    #[test]
    fn an_rtl_cell_named_like_a_gate_is_a_fixed_name_by_its_leaf() {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        ir.fixed_cell(m, LibCellId::new(0), "g7", &[], &[], None)
            .unwrap();
        ir.fixed_cell(m, LibCellId::new(0), "u/sub/g12", &[], &[], None)
            .unwrap();
        ir.fixed_cell(m, LibCellId::new(0), "keep", &[], &[], None)
            .unwrap();
        let names: Vec<String> = fixed_names(&ir).into_iter().collect();
        assert_eq!(names, ["g12", "g7", "keep"]);
    }
}
