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
    GateInst, NetRegion, NetView, check_region, cover_is_current, design_gates, gate_inst,
    grow_with, import_after, import_region, split_by_cost,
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
    /// The regions left as they are because their cover drives an output from a constant or
    /// reads one (a leaf net that is only a constant of the timer is an ordinary input).
    pub constant_left: u32,
    /// Of those, the regions whose cover drives an output from a constant or reads one.
    pub constant_cover: u32,
    /// The regions the round grew from the critical gates.
    pub found: u32,
    /// The regions that could not be read (`SYN0432`, `SYN0433`).
    pub unreadable: u32,
    /// The regions left as they are because their cover needs a buffer and the libraries have
    /// none.
    pub no_buffer: u32,
    /// Cells with two outputs in the regions before the splices.
    pub multi_before: u32,
    /// Cells with two outputs the splices made.
    pub multi_after: u32,
    /// The worst gate slack before the round, in ps.
    pub worst_slack_before_ps: Option<f64>,
    /// The notes of the planning, in region order.
    pub notes: Vec<Diagnostic>,
    /// The instances the splices made, with their module.
    pub created_ids: Vec<(ModuleId, InstId)>,
    /// The instances the splices deleted, with their module.
    pub deleted_ids: Vec<(ModuleId, InstId)>,
    /// The regions whose cover was spliced.
    pub spliced: u32,
    /// The regions left as they are because their cover is larger than their cells (a
    /// rewrite that only shrinks).
    pub skipped_larger: u32,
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
    /// No region could be read and kept (none was grown, or each is unreadable, needs a missing
    /// buffer or has a cover that reads a constant).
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

/// What a round changed in the state, to take it back: the gates it deleted (with their
/// module), the instances it created and the counters of the names it moved.
struct Undo {
    removed: Vec<(ModuleId, GateInst)>,
    created: Vec<(ModuleId, InstId)>,
    /// The counter of each module whose names the round used, before the round (`None`: none).
    names: Vec<(u32, Option<u32>)>,
}

/// The name counters of a round: the ones of `RoundState` and the ones the round moved. Only
/// the modules the round splices into are copied.
pub(crate) struct Names<'a> {
    base: &'a BTreeMap<u32, u32>,
    moved: BTreeMap<u32, u32>,
}

impl<'a> Names<'a> {
    fn new(base: &'a BTreeMap<u32, u32>) -> Names<'a> {
        Names {
            base,
            moved: BTreeMap::new(),
        }
    }

    /// The counter of module `m`.
    fn next(&mut self, m: ModuleId) -> &mut u32 {
        let base = self.base.get(&m.raw()).copied().unwrap_or(0);
        self.moved.entry(m.raw()).or_insert(base)
    }
}

/// Takes the gates of `ids` (ascending) out of `list` (ascending by instance) and returns them:
/// the list is cut at the first of them and the rest is put back in one pass. Work: the part of
/// the list from the first gate on, and `ids`; no scan of the part before it.
fn take_out(list: &mut Vec<GateInst>, ids: &[u32]) -> Vec<GateInst> {
    let Some(&first) = ids.first() else {
        return Vec::new();
    };
    let start = list.partition_point(|g| g.inst.raw() < first);
    let tail = list.split_off(start);
    let mut gone = Vec::new();
    let mut at = 0;
    for g in tail {
        while at < ids.len() && ids[at] < g.inst.raw() {
            at += 1;
        }
        if at < ids.len() && ids[at] == g.inst.raw() {
            gone.push(g);
        } else {
            list.push(g);
        }
    }
    gone
}

/// Merges `items` into `list` (ascending by instance) in one pass over the tail of the list from
/// the first of them. Work: that tail and `items`.
fn put_in(list: &mut Vec<GateInst>, mut items: Vec<GateInst>) {
    items.sort_by_key(|g| g.inst.raw());
    let Some(first) = items.first().map(|g| g.inst.raw()) else {
        return;
    };
    let start = list.partition_point(|g| g.inst.raw() < first);
    let tail = list.split_off(start);
    let mut a = tail.into_iter().peekable();
    let mut b = items.into_iter().peekable();
    loop {
        let take_a = match (a.peek(), b.peek()) {
            (Some(x), Some(y)) => x.inst.raw() <= y.inst.raw(),
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        if let Some(g) = if take_a { a.next() } else { b.next() } {
            list.push(g);
        }
    }
}

/// What carries across rounds of a loop: the gates of each module, the net view and the next
/// names. A round patches each from the instances it created and deleted; the patch of a round
/// is a layer over the state before it ([`RoundState::undo_round`] takes it off, and
/// [`RoundState::keep_round`] drops what is needed to take it off), so a loop never reads the
/// design again.
///
/// Work and memory: a round patches the sorted gate lists in place: the first changed gate of
/// each touched module is found by binary search, and the deleted gates are taken out and the
/// created ones merged in with one pass over the tail of that list from there (`take_out`,
/// `put_in`), so a round costs its edit and the tail of the lists it touches, never the other
/// modules. The one undo record holds the deleted gates, the created IDs and the counters of the
/// modules the round named cells in: the edit of the round, never the design, and it is cleared
/// when the round is kept; taking the round off is the same two passes. The net view takes one layer of the touched nets;
/// the names are one counter per module.
pub(crate) struct RoundState {
    gates: Gates,
    view: NetView,
    names: BTreeMap<u32, u32>,
    fixed: BTreeSet<String>,
    undo: Option<Undo>,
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
            undo: None,
        })
    }

    /// Takes the gates out that `dont_touch` marks, or that have a pin on a marked net: a
    /// region never holds them, so a marked net stays a leaf net and nothing replaces a marked
    /// instance. Returns the objects that stopped the remap. One pass over the pins of the
    /// design, once per command, and only when a net is marked.
    pub(crate) fn exclude_marked(
        &mut self,
        d: &sc_db::Design,
        dt: &sc_db::dont_touch::DontTouch,
    ) -> sc_opt::Blocked {
        use sc_opt::{Blocked, Fix, Object};
        let mut blocked = Blocked::default();
        if dt.is_empty() {
            return blocked;
        }
        let mut hit: BTreeSet<InstId> = BTreeSet::new();
        if dt.nets().next().is_some() {
            for p in 0..d.pins.len() {
                if let Some(n) = *d.pins.net.get(p)
                    && dt.net(n)
                {
                    let inst = *d.pins.inst.get(p);
                    if self.is_gate(inst) {
                        hit.insert(inst);
                        blocked.add(Object::Net(n), Fix::Remap);
                    }
                }
            }
        }
        for i in dt.insts() {
            if self.is_gate(i) {
                hit.insert(i);
                blocked.add(Object::Inst(i), Fix::Remap);
            }
        }
        let mut by_module: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for i in hit {
            by_module
                .entry(d.insts.parent.get(i.raw()).raw())
                .or_default()
                .push(i.raw());
        }
        for (m, ids) in by_module {
            if let Some(list) = self.list(ModuleId::new(m)) {
                take_out(list, &ids);
            }
        }
        self.gates.retain(|(_, g)| !g.is_empty());
        blocked
    }

    /// Takes the gates `ids` (any order) out of the gate lists, and returns how many.
    pub(crate) fn exclude_gates(&mut self, d: &sc_db::Design, ids: &[InstId]) -> u32 {
        let hit: BTreeSet<InstId> = ids.iter().copied().filter(|&i| self.is_gate(i)).collect();
        let count = u32::try_from(hit.len()).unwrap_or(u32::MAX);
        let mut by_module: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for i in hit {
            by_module
                .entry(d.insts.parent.get(i.raw()).raw())
                .or_default()
                .push(i.raw());
        }
        for (m, ids) in by_module {
            if let Some(list) = self.list(ModuleId::new(m)) {
                take_out(list, &ids);
            }
        }
        self.gates.retain(|(_, g)| !g.is_empty());
        count
    }

    /// Takes the gates that touch a net `is_constant` out of the gate lists, and returns how many.
    /// A constant of the timer (a tie, a case analysis, a value propagated from them) is no
    /// logic to restructure: the region that reads it keeps it as a net, but an edit on the
    /// net makes the timer build again, so the gates around it stay as they are and the
    /// regions grow from the rest. The net is never folded.
    pub(crate) fn exclude_constants(
        &mut self,
        d: &sc_db::Design,
        is_constant: impl Fn(NetId) -> bool,
    ) -> u32 {
        let mut hit: Vec<InstId> = Vec::new();
        for p in 0..d.pins.len() {
            if let Some(n) = *d.pins.net.get(p)
                && is_constant(n)
            {
                hit.push(*d.pins.inst.get(p));
            }
        }
        self.exclude_gates(d, &hit)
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

    /// The round is kept: its undo record is dropped.
    pub(crate) fn keep_round(&mut self) {
        self.undo = None;
    }

    /// Takes the newest round off: gates, view and names are as they were before it. Nothing
    /// when the round was kept.
    pub(crate) fn undo_round(&mut self) {
        let Some(u) = self.undo.take() else {
            return;
        };
        // The gates the round made go out and the ones it deleted come back, one pass over the
        // tail of each touched list from its first changed gate.
        let mut made: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &(m, i) in &u.created {
            made.entry(m.raw()).or_default().push(i.raw());
        }
        for (m, mut ids) in made {
            ids.sort_unstable();
            if let Some(list) = self.list(ModuleId::new(m)) {
                take_out(list, &ids);
            }
        }
        let mut back: BTreeMap<u32, Vec<GateInst>> = BTreeMap::new();
        for (m, g) in u.removed {
            back.entry(m.raw()).or_default().push(g);
        }
        for (m, gates) in back {
            put_in(self.list_or_new(ModuleId::new(m)), gates);
        }
        self.gates.retain(|(_, g)| !g.is_empty());
        for (m, n) in u.names {
            match n {
                Some(n) => {
                    self.names.insert(m, n);
                }
                None => {
                    self.names.remove(&m);
                }
            }
        }
        self.view.pop_layer();
    }

    /// The gate list of module `m`, when it has one.
    fn list(&mut self, m: ModuleId) -> Option<&mut Vec<GateInst>> {
        let k = self
            .gates
            .binary_search_by_key(&m.raw(), |x| x.0.raw())
            .ok()?;
        Some(&mut self.gates[k].1)
    }

    /// The gate list of module `m`, made when the module has none.
    fn list_or_new(&mut self, m: ModuleId) -> &mut Vec<GateInst> {
        let k = match self.gates.binary_search_by_key(&m.raw(), |x| x.0.raw()) {
            Ok(k) => k,
            Err(k) => {
                self.gates.insert(k, (m, Vec::new()));
                k
            }
        };
        &mut self.gates[k].1
    }

    /// Patches the state by a round that spliced `report` into `after` (the design of the open
    /// transaction), from `before` (the design the round read); `names` are the counters the
    /// round moved.
    fn patch(
        &mut self,
        before: &sc_db::Design,
        after: &sc_db::Design,
        names: BTreeMap<u32, u32>,
        report: &ScopeReport,
    ) -> Result<(), Diagnostic> {
        // The new gates are read first: an error leaves the state as it was.
        let mut made: Vec<(ModuleId, GateInst)> = Vec::new();
        for &(m, i) in &report.created_ids {
            if let Some(g) = gate_inst(after, i, &self.fixed)? {
                made.push((m, g));
            }
        }
        let mut removed: Vec<(ModuleId, GateInst)> = Vec::new();
        let mut doomed: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &(m, i) in &report.deleted_ids {
            doomed.entry(m.raw()).or_default().push(i.raw());
        }
        for (m, mut ids) in doomed {
            ids.sort_unstable();
            let Some(list) = self.list(ModuleId::new(m)) else {
                continue;
            };
            removed.extend(
                take_out(list, &ids)
                    .into_iter()
                    .map(|g| (ModuleId::new(m), g)),
            );
        }
        let mut by_module: BTreeMap<u32, Vec<GateInst>> = BTreeMap::new();
        for (m, g) in made {
            by_module.entry(m.raw()).or_default().push(g);
        }
        for (m, gates) in by_module {
            put_in(self.list_or_new(ModuleId::new(m)), gates);
        }
        self.gates.retain(|(_, g)| !g.is_empty());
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
        let before_names: Vec<(u32, Option<u32>)> = names
            .keys()
            .map(|m| (*m, self.names.get(m).copied()))
            .collect();
        self.names.extend(names);
        self.undo = Some(Undo {
            removed,
            created: report.created_ids.clone(),
            names: before_names,
        });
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
    /// Whether a leaf of the region is a constant net of the timer (the gates around such nets
    /// are out of the plan, so this is a guard).
    const_leaf: bool,
}

/// What a wave of the plan holds besides the regions.
struct Wave<'a> {
    libs: &'a sc_db::LibSet,
    lib: &'a MatchLib,
    opts: &'a MapOpts,
    rw: &'a dyn RegionRewrite,
    checks: Option<&'a CheckOpts>,
    live: &'a sc_api::live::Live,
    before: &'a sc_db::Design,
}

/// Whether the cover `c` of region `p` has less area than the cells it replaces, with the
/// buffers of its feeds.
fn shrinks(
    w: &Wave<'_>,
    p: &Prepared,
    c: &RegionCover,
    buffer: Option<sc_synth::RegionBuffer>,
) -> bool {
    let old = region_area(w.before, w.libs, &p.region.region.gates);
    let feeds = f64::from(u32::try_from(c.feeds.len()).unwrap_or(u32::MAX));
    let feed = buffer
        .and_then(|b| w.libs.master(b.cell).area_um2)
        .unwrap_or(0.0)
        * feeds;
    c.area + feed + super::scoped_hook::inflated(p.index) < old - 1e-9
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
fn run_wave(
    t: &mut sc_db::Txn<'_>,
    w: &Wave<'_>,
    wave: &[Prepared],
    names: &mut Names<'_>,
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
            || super::scoped_hook::constant_cover(p.region.region.gates.len());
        if p.const_leaf || const_cover {
            report.constant_left += 1;
            report.constant_cover += u32::from(const_cover);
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
        // A rewrite that only shrinks never makes a region bigger: a cover with at least the
        // area of the cells it replaces (and the buffers of its feeds) leaves the region as it
        // is.
        if w.rw.shrink_only() && !shrinks(w, p, c, buffer) {
            report.skipped_larger += 1;
            continue;
        }
        report.spliced += 1;
        kept.push((p, c));
    }
    let wave: Vec<&Prepared> = kept.iter().map(|k| k.0).collect();
    let mut afters: Vec<NetRegion> = Vec::new();
    for &(p, c) in &kept {
        let splice_phase = w.live.phase("splice");
        let next = names.next(p.module);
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
    opts: &MapOpts,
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
    for ((m, gates), seeds) in st.gates.iter().zip(&seeds) {
        for r in grow_with(design, gates, seeds, rw.halo(), rw.siblings()) {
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
                    if d.code().as_str() == sc_synth::codes::SYN0432.as_str()
                        || d.code().as_str() == sc_synth::codes::SYN0433.as_str() =>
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
    st.patch(design, t.design(), moved, &report).map_err(one)?;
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
    opts: &MapOpts,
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
    // The marked cells and nets of `set_dont_touch` are no gates of a region.
    let blocked = st.exclude_marked(design, &prov.dont_touch());
    for d in blocked.diagnostics("synth.map", design, design) {
        env.emit(d);
    }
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
        two_outputs: false,
        shrink_only: false,
    };
    let rw: &dyn RegionRewrite = if crit { &critical } else { &area };
    rewrite_round(
        env, &mut prov, &mut st, snap, t, lib, rw, opts, bound, checks,
    )
}

#[cfg(test)]
mod tests {
    use super::{RoundState, ScopeReport, fixed_names};
    use crate::synth::rewrite::tests::{chain, sky130};
    use sc_core::id::ModuleId;
    use sc_core::names::NameLookup;
    use sc_db::MasterRef;
    use sc_synth::net_region::design_gates;
    use std::collections::{BTreeMap, BTreeSet};

    type Gates = Vec<(ModuleId, Vec<sc_synth::net_region::GateInst>)>;

    /// `g0 = nand2_1`, `g1 = inv_1` and a sink; a round that deletes `g1` and makes `g7`, an
    /// inverter on the same nets, is patched into the state. Returns the state, the gates
    /// before the round and the gates a fresh read of the design after it gives.
    fn spliced() -> (RoundState, Gates, Gates, sc_db::Design) {
        let libs = sky130();
        let (mut db, _g0, g1) = chain(1);
        let before = db.snapshot();
        let none = BTreeSet::new();
        let mut st = RoundState::new(&before.design, none.clone()).unwrap();
        let first = design_gates(&before.design, &none).unwrap();
        assert_eq!(st.gates, first);
        let top = ModuleId::new(0);
        let d = &before.design;
        let pins: Vec<_> = d
            .pins_of(g1)
            .into_iter()
            .map(|p| {
                (
                    d.name(*d.pins.port.get(p.raw())).to_owned(),
                    d.pins.net.get(p.raw()).unwrap(),
                )
            })
            .collect();
        let mut t = db.begin();
        t.delete_inst(g1).unwrap();
        let inv = libs.cell("sky130_fd_sc_hd__inv_1").unwrap();
        let g7 = t.add_inst("g7", top, MasterRef::LibCell(inv)).unwrap();
        for (name, net) in &pins {
            let pin = t.add_pin(g7, name).unwrap();
            t.connect(pin, Some(*net)).unwrap();
        }
        let report = ScopeReport {
            created_ids: vec![(top, g7)],
            deleted_ids: vec![(top, g1)],
            ..ScopeReport::default()
        };
        let mut moved = BTreeMap::new();
        moved.insert(0, 8);
        st.patch(&before.design, t.design(), moved, &report)
            .unwrap();
        let _ = t.commit("round");
        let fresh = design_gates(&db.snapshot().design, &none).unwrap();
        (st, first, fresh, before.design.clone())
    }

    #[test]
    fn a_round_patches_the_gate_lists_in_place_and_takes_them_back() {
        let (mut st, first, fresh, before) = spliced();
        assert_eq!(st.gates, fresh);
        assert_ne!(st.gates, first);
        assert_eq!(st.names.get(&0), Some(&8));
        st.undo_round();
        assert_eq!(st.gates, first);
        assert_eq!(st.names, sc_synth::next_names(&before));
    }

    fn gate(i: u32) -> sc_synth::net_region::GateInst {
        sc_synth::net_region::GateInst {
            inst: sc_core::id::InstId::new(i),
            outputs: Vec::new(),
        }
    }

    fn ids(list: &[sc_synth::net_region::GateInst]) -> Vec<u32> {
        list.iter().map(|g| g.inst.raw()).collect()
    }

    #[test]
    fn gates_are_taken_out_and_merged_in_with_the_list_in_order() {
        let mut list: Vec<_> = [2, 3, 5, 8, 9, 13, 21].into_iter().map(gate).collect();
        // The ones before the first id are not touched; the ones that are not in the list are
        // not returned.
        let gone = super::take_out(&mut list, &[3, 4, 9, 21, 30]);
        assert_eq!(ids(&gone), [3, 9, 21]);
        assert_eq!(ids(&list), [2, 5, 8, 13]);
        assert_eq!(super::take_out(&mut list, &[]).len(), 0);
        // They come back in place, in any order, among the new ones past the end.
        super::put_in(&mut list, [21, 3, 40, 9, 1].into_iter().map(gate).collect());
        assert_eq!(ids(&list), [1, 2, 3, 5, 8, 9, 13, 21, 40]);
        super::put_in(&mut list, Vec::new());
        assert_eq!(ids(&list), [1, 2, 3, 5, 8, 9, 13, 21, 40]);
    }

    #[test]
    fn a_kept_round_has_no_undo_record() {
        let (mut st, _, fresh, _) = spliced();
        st.keep_round();
        st.undo_round();
        assert_eq!(st.gates, fresh);
        assert_eq!(st.names.get(&0), Some(&8));
    }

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
