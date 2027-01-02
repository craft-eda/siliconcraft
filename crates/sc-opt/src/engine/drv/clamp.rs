//! Forward-clamped slew state for [`super::RepairDesign`].
//!
//! Computes the forward-pass slew clamping of the published design-rule repair without modifying
//! the timer: every sink pin whose slew exceeds its unmargined transition limit is clamped to that
//! limit on both edges, and downstream combinational gates whose inputs are clamped or changed are
//! re-evaluated in level order with one `StageTree` build per net.
//!
//! Built once at the start of the pass in parallel chunks, then updated incrementally across edits
//! in the dirty cone of each commit (rebuilding only on a graph renumber or rebuild). Every read of
//! `open` and `facts` is O(1) in the vertex count and deterministic across thread counts.
//!
//! Memory: this is a design-sized table of 48 bytes per graph vertex (`VertexSlot`: `raw` 16,
//! `lim` 8, `clamped` 16, `key` 4, `changed` 1, padding 3); `remap_on_renumber` temporarily holds
//! 4 bytes per design pin/port plus the rebuilt vertex array (~96 bytes per vertex peak);
//! `check_matches` (`run.self_check`, off in production) builds one temporary table, once, at the
//! end of the run: its cost is a scan of every vertex and net, in proportion to the design, so it
//! must not run per commit. Development cost only.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, LibCellId, NetId};
use craft_db::Design;
use craft_db::library::PinDirection;
use craft_kernel::{for_chunks_mut, map_range, try_map_costed};
use sc_timing::Scenario;
use sc_timing::drc::NetKind;
use sc_timing::graph::{ArcKind, Graph, NONE};
use sc_timing::stage::StageCalc;
use sc_timing::types::{El, VertexId};

use super::net::{active_cell_inputs, nan_max, same};
use crate::codes::DRV_CLAMP_CHECK;
use crate::engine::read::DrcReader;
use crate::plan::ResizePlan;

const INIT_BLOCK: usize = 4096;
const NET_SCAN_BLOCK: usize = 4096;
const CHECK_BLOCK: usize = 8192;
const PORT_KEY_BIT: u32 = 0x8000_0000;

#[derive(Clone, Copy)]
struct VertexSlot {
    raw: [f64; 2],
    lim: f64,
    clamped: [f64; 2],
    key: u32,
    changed: bool,
}

const UNINIT_SLOT: VertexSlot = VertexSlot {
    raw: [f64::NAN; 2],
    lim: f64::INFINITY,
    clamped: [f64::NAN; 2],
    key: NONE,
    changed: false,
};

impl VertexSlot {
    #[inline]
    fn matches(self, other: &Self) -> bool {
        same(self.raw, other.raw)
            && self.lim.to_bits() == other.lim.to_bits()
            && same(self.clamped, other.clamped)
            && self.changed == other.changed
            && self.key == other.key
    }
}

/// One active input of a driver: its library pin and the clamped slew it is timed at.
struct StageInput {
    lib_pin: u16,
    slew: [f64; 2],
}

enum EvalOut {
    Values {
        sinks: Arc<[u32]>,
        slews: Arc<[[f64; 2]]>,
    },
    UseRaw,
}

#[inline]
fn clamp_slew(s: [f64; 2], lim: f64) -> [f64; 2] {
    if lim.is_finite() && s.iter().any(|&x| x > lim) {
        [lim, lim]
    } else {
        s
    }
}

/// Changes committed in one wave, for updating [`ClampState`].
pub(super) struct CommitDelta<'a> {
    pub edit_nets: &'a [NetId],
    pub left_out: &'a BTreeSet<usize>,
    pub buffers: &'a [(InstId, craft_core::geom::Point)],
    pub resizes: &'a [ResizePlan],
    /// Cells displaced by legalization in this wave (buffers, resizes, and neighbours).
    pub moved: &'a [InstId],
}

/// Cached forward-clamped late slews per graph vertex across `RepairDesign` waves.
///
/// Memory: 48 bytes per graph vertex in one dense `VertexSlot` array, plus `deferred` holding at
/// most the frontier nets skipped above `effective_max` when `max_lvl < u32::MAX`. A deferred
/// net is named by the key of its driver pin (`Timer::vertex_key`), never by its flat net index:
/// an edit across modules splits and joins flat nets and numbers them again, and the key is the
/// same before and after.
pub(super) struct ClampState {
    slots: Vec<VertexSlot>,
    deferred: BTreeMap<u32, Vec<u32>>,
    rebuilds: u64,
    renumbers: u64,
    timer_slew_margin: f64,
    margin_factor: f64,
    no_clamp: bool,
    no_propagate: bool,
    /// Test fault `drv.clamp_no_update`: a commit keeps the cached values (stale state).
    pub no_update: bool,
    pub evals: u64,
    /// The fresh builds `check_matches` compared the kept values with.
    pub checks: u64,
}

struct DirtyQueue<'a> {
    g: &'a Graph,
    tm: &'a sc_timing::Timer,
    dirty: BTreeMap<u32, Vec<u32>>,
    deferred: &'a mut BTreeMap<u32, Vec<u32>>,
    visits: BTreeMap<u32, u8>,
    effective_max: u32,
    no_propagate: bool,
}

impl DirtyQueue<'_> {
    fn enqueue_fanout(&mut self, si: usize, lvl: u32) {
        for &a in self.g.fanout.row(si) {
            let ai = a.0 as usize;
            if !matches!(self.g.arcs.kind[ai], ArcKind::Cell(_)) || self.g.arcs.disabled[ai] {
                continue;
            }
            let drv = self.g.arcs.to[ai];
            let Some(f_out) = self.tm.vertex_net(VertexId(drv)) else {
                continue;
            };
            if self.tm.net_kind(f_out) != NetKind::Data {
                continue;
            }
            let out_lvl = self.tm.net_level(f_out).unwrap_or(0);
            if !self.no_propagate {
                if out_lvl > self.effective_max {
                    if let Some(k) = driver_key(self.g, self.tm, f_out) {
                        push_unique_tail(self.deferred.entry(out_lvl).or_default(), k);
                    }
                } else if out_lvl > lvl
                    // A cut arc goes back to a lower level; a loop through cut arcs (a register
                    // whose output reaches its own clock pin) is followed at most twice per
                    // update, so its values can depend on the order of the edits, and the
                    // self-check may then report it (`OPT0135`).
                    || (self.g.arcs.cut[ai] && *self.visits.get(&f_out).unwrap_or(&0) < 2)
                {
                    if out_lvl <= lvl {
                        *self.visits.entry(f_out).or_insert(0) += 1;
                    }
                    push_unique_tail(self.dirty.entry(out_lvl).or_default(), f_out);
                }
            }
        }
    }

    fn apply_sink(
        &mut self,
        slots: &mut [VertexSlot],
        lvl: u32,
        s: u32,
        new_s: [f64; 2],
        new_raw: [f64; 2],
    ) {
        let si = s as usize;
        let slot = &mut slots[si];
        let new_c = clamp_slew(new_s, slot.lim);
        let new_chg = !same(new_c, new_raw);
        if !same(new_raw, slot.raw) || !same(new_c, slot.clamped) || new_chg != slot.changed {
            slot.raw = new_raw;
            slot.clamped = new_c;
            slot.changed = new_chg;
            self.enqueue_fanout(si, lvl);
        }
    }
}

/// The key of the driver pin of flat net `f` (`Timer::vertex_key`), `None` for a net with no
/// driver. It names the net across a renumbering of the flat nets.
fn driver_key(g: &Graph, tm: &sc_timing::Timer, f: u32) -> Option<u32> {
    let d = *g.nets.driver.get(f as usize)?;
    if d == NONE {
        return None;
    }
    tm.vertex_key(VertexId(d))
}

/// The flat net of the pin or port that `key` names now.
fn net_of_key(tm: &sc_timing::Timer, key: u32) -> Option<u32> {
    tm.vertex_net(tm.key_vertex(key)?)
}

#[inline]
fn push_unique_tail(v: &mut Vec<u32>, x: u32) {
    if v.last() != Some(&x) {
        v.push(x);
    }
}

impl ClampState {
    /// Builds the initial forward-clamped slew table for the current timer state.
    pub(super) fn new(
        rd: &DrcReader<'_>,
        calc: &StageCalc<'_>,
        timer_slew_margin: f64,
        no_clamp: bool,
        no_propagate: bool,
    ) -> Result<Self, Diagnostic> {
        // What the timer recorded before this build is in the build. The fresh build of the
        // self-check (`new_until`) must not take it from the live state.
        let _ = rd.drc.take_latch_moves();
        Self::new_until(
            rd,
            calc,
            timer_slew_margin,
            no_clamp,
            no_propagate,
            u32::MAX,
        )
    }

    fn new_until(
        rd: &DrcReader<'_>,
        calc: &StageCalc<'_>,
        timer_slew_margin: f64,
        no_clamp: bool,
        no_propagate: bool,
        check_lvl: u32,
    ) -> Result<Self, Diagnostic> {
        let margin_factor = 1.0 - timer_slew_margin / 100.0;
        let mut st = ClampState {
            slots: Vec::new(),
            deferred: BTreeMap::new(),
            rebuilds: 0,
            renumbers: 0,
            timer_slew_margin,
            margin_factor,
            no_clamp,
            no_propagate,
            no_update: false,
            evals: 0,
            checks: 0,
        };
        if no_clamp {
            let stats = rd.drc.incr_stats();
            st.rebuilds = stats.rebuilds;
            st.renumbers = stats.renumbers;
        } else {
            st.rebuild_until(rd, calc, check_lvl)?;
        }
        Ok(st)
    }

    /// Returns `(raw, clamped)` late slew at vertex `v`, or reads `raw` directly when clamping is off.
    pub(super) fn slew(
        &self,
        rd: &DrcReader<'_>,
        v: u32,
    ) -> Result<([f64; 2], [f64; 2]), Diagnostic> {
        let idx = v as usize;
        if !self.no_clamp
            && let Some(slot) = self.slots.get(idx)
        {
            return Ok((slot.raw, slot.clamped));
        }
        let raw = rd.drc.timer().slew_ready(VertexId(v), Scenario(0))?[El::Late.idx()];
        Ok((raw, raw))
    }

    /// The margined slew limit of vertex `v`, infinite without one.
    pub(super) fn limit(&self, v: u32) -> f64 {
        self.slots.get(v as usize).map_or(f64::INFINITY, |s| s.lim)
    }

    /// Rebuilds all vertex entries and propagates clamped slews across all data nets.
    pub(super) fn rebuild(
        &mut self,
        rd: &DrcReader<'_>,
        calc: &StageCalc<'_>,
    ) -> Result<(), Diagnostic> {
        self.rebuild_until(rd, calc, u32::MAX)
    }

    fn rebuild_until(
        &mut self,
        rd: &DrcReader<'_>,
        calc: &StageCalc<'_>,
        check_lvl: u32,
    ) -> Result<(), Diagnostic> {
        let g = rd.drc.graph();
        let n_verts = g.vlevel.len();
        self.slots.clear();
        self.deferred.clear();
        self.init_range_until(rd, 0, n_verts, check_lvl)?;

        let prop_max = if check_lvl == u32::MAX {
            u32::MAX
        } else {
            check_lvl.saturating_sub(1)
        };
        let mut dirty: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        if check_lvl > 0 {
            let n_nets = rd.drc.net_count() as usize;
            let n_chunks = n_nets.div_ceil(NET_SCAN_BLOCK);
            let chunks = map_range(n_chunks, |c| {
                let lo = c * NET_SCAN_BLOCK;
                let hi = (lo + NET_SCAN_BLOCK).min(n_nets);
                let mut found = Vec::new();
                for fi in lo..hi {
                    let f = u32::try_from(fi).unwrap_or(NONE);
                    if rd.drc.net_kind(f) != NetKind::Data {
                        continue;
                    }
                    let d = g.nets.driver[fi];
                    if d != NONE && self.has_changed_input(g, d) {
                        let lvl = rd.drc.net_level(f).unwrap_or(0);
                        if lvl <= prop_max {
                            found.push((lvl, f));
                        }
                    }
                }
                found
            });
            for chunk in chunks {
                for (lvl, f) in chunk {
                    dirty.entry(lvl).or_default().push(f);
                }
            }
        }
        self.propagate_dirty(rd, calc, dirty, prop_max)?;

        let stats = rd.drc.incr_stats();
        self.rebuilds = stats.rebuilds;
        self.renumbers = stats.renumbers;
        Ok(())
    }

    /// Updates `ClampState` incrementally after a committed wave and timer sync.
    pub(super) fn update_after_commit(
        &mut self,
        rd: &DrcReader<'_>,
        calc: &StageCalc<'_>,
        delta: &CommitDelta<'_>,
        max_lvl: u32,
    ) -> Result<(), Diagnostic> {
        if self.no_clamp {
            return Ok(());
        }
        // The latches whose borrow moved since the last update: the slew at their outputs and
        // at the sinks behind them changed in the timer with no edit of their nets.
        let latch_moves = rd.drc.take_latch_moves();
        let stats = rd.drc.incr_stats();
        if stats.rebuilds != self.rebuilds {
            return self.rebuild(rd, calc);
        }
        let g = rd.drc.graph();
        if stats.renumbers == self.renumbers {
            let n_verts = g.vlevel.len();
            let old_verts = self.slots.len();
            if n_verts > old_verts {
                self.init_range(rd, old_verts, n_verts)?;
            } else if n_verts < old_verts {
                self.slots.truncate(n_verts);
            }
        } else {
            self.remap_on_renumber(rd, stats.renumbers)?;
        }

        // Refresh limits on input pins of resized cells (cell change can change pin max_transition),
        // initialize newly inserted buffer pins (including recycled spare slots), and refresh
        // non-data pins of legalized neighbours in place.
        let tm = rd.drc.timer();
        for r in delta.resizes {
            self.refresh_inst_pins(rd, g, tm, r.inst, false)?;
        }
        for &inst in delta.moved {
            self.refresh_inst_pins(rd, g, tm, inst, false)?;
        }
        for &(b, _) in delta.buffers {
            self.refresh_inst_pins(rd, g, tm, b, true)?;
        }
        if self.no_update {
            return Ok(());
        }

        let mut seed_flats: Vec<u32> = Vec::new();
        for (k, &net) in delta.edit_nets.iter().enumerate() {
            if !delta.left_out.contains(&k)
                && let Some(f) = rd.drc.flat_net(net)
            {
                seed_flats.push(f);
            }
        }
        for &(b, _) in delta.buffers {
            collect_inst_flats(rd, rd.design, b, &mut seed_flats);
        }
        for r in delta.resizes {
            collect_inst_flats(rd, rd.design, r.inst, &mut seed_flats);
        }
        for &inst in delta.moved {
            collect_inst_flats(rd, rd.design, inst, &mut seed_flats);
        }
        for q in latch_moves {
            if let Some(f) = tm.vertex_net(VertexId(q)) {
                seed_flats.push(f);
            }
        }
        seed_flats.sort_unstable();
        seed_flats.dedup();
        // Cutoff invariant: `Drv::run` pops waves in non-increasing level order and requeues
        // only at strictly lower levels (`l < lvl`). A wave reads the input pins of the drivers
        // of its nets, which sit below the nets, except the clock pins behind a register (a cut
        // arc, left out of the levels). `max_lvl` (`wave_levels`) covers both for the nets of
        // this commit, and `Drv::read` calls `catch_up` with the bound of the next wave before it
        // reads. Any net skipped above `effective_max` stays in `deferred` until a bound reaches
        // it. With latches there is no such bound (`has_latches`).
        let effective_max = if rd.drc.has_latches() {
            u32::MAX
        } else {
            max_lvl
        };
        // A net that is not a data net (a propagated clock) is not timed again here but its sinks
        // still take the slews of the timer, so it is seeded as well.
        let mut dirty: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        self.drain_deferred(rd, effective_max, &mut dirty);
        for f in seed_flats {
            if g.nets.driver[f as usize] == NONE {
                continue;
            }
            let lvl = rd.drc.net_level(f).unwrap_or(0);
            if lvl <= effective_max {
                push_unique_tail(dirty.entry(lvl).or_default(), f);
            } else if let Some(k) = driver_key(g, tm, f) {
                push_unique_tail(self.deferred.entry(lvl).or_default(), k);
            }
        }
        if dirty.is_empty() {
            return Ok(());
        }
        self.propagate_dirty(rd, calc, dirty, effective_max)
    }

    /// Moves the deferred nets at or below `effective_max` into `dirty`, by their level now; one
    /// still above it goes back to `deferred`.
    fn drain_deferred(
        &mut self,
        rd: &DrcReader<'_>,
        effective_max: u32,
        dirty: &mut BTreeMap<u32, Vec<u32>>,
    ) {
        let g = rd.drc.graph();
        let tm = rd.drc.timer();
        while let Some((&old_lvl, _)) = self.deferred.first_key_value() {
            if old_lvl > effective_max {
                break;
            }
            if let Some((_, mut nets)) = self.deferred.pop_first() {
                nets.sort_unstable();
                nets.dedup();
                for k in nets {
                    let Some(f) = net_of_key(tm, k) else {
                        continue;
                    };
                    if g.nets.driver[f as usize] == NONE {
                        continue;
                    }
                    let cur_lvl = rd.drc.net_level(f).unwrap_or(0);
                    if cur_lvl <= effective_max {
                        push_unique_tail(dirty.entry(cur_lvl).or_default(), f);
                    } else if let Some(k) = driver_key(g, tm, f) {
                        push_unique_tail(self.deferred.entry(cur_lvl).or_default(), k);
                    }
                }
            }
        }
    }

    /// Brings the kept values up to the level bound `need` of a wave about to read: drains the
    /// deferred nets at or below it and follows a graph change of the timer since the last
    /// update.
    pub(super) fn catch_up(
        &mut self,
        rd: &DrcReader<'_>,
        calc: &StageCalc<'_>,
        need: u32,
    ) -> Result<(), Diagnostic> {
        if self.no_clamp {
            return Ok(());
        }
        let stats = rd.drc.incr_stats();
        let bound = if rd.drc.has_latches() { u32::MAX } else { need };
        let pending = stats.rebuilds != self.rebuilds
            || stats.renumbers != self.renumbers
            || rd.drc.graph().vlevel.len() != self.slots.len()
            || self
                .deferred
                .first_key_value()
                .is_some_and(|(&l, _)| l <= bound);
        if !pending {
            return Ok(());
        }
        let empty = BTreeSet::new();
        self.update_after_commit(
            rd,
            calc,
            &CommitDelta {
                edit_nets: &[],
                left_out: &empty,
                buffers: &[],
                resizes: &[],
                moved: &[],
            },
            need,
        )
    }

    /// Rebuilds a fresh [`ClampState`] from the current timer state and verifies every live vertex
    /// on a net at or below `max_lvl` (`u32::MAX` when latches are present) matches bit for bit (`OPT0135`).
    pub(super) fn check_matches(
        &mut self,
        rd: &DrcReader<'_>,
        calc: &StageCalc<'_>,
        max_lvl: u32,
    ) -> Result<(), Diagnostic> {
        // `drv.no_clamp_propagate` breaks the rule in the initial build as well, so a fresh build
        // differs by design and the check stays off; `drv.clamp_no_update` keeps it on.
        if self.no_clamp || self.no_propagate {
            return Ok(());
        }
        let check_lvl = if rd.drc.has_latches() {
            u32::MAX
        } else {
            max_lvl
        };
        self.checks += 1;
        let fresh =
            ClampState::new_until(rd, calc, self.timer_slew_margin, false, false, check_lvl)?;
        let g = rd.drc.graph();
        let tm = rd.drc.timer();
        if self.slots.len() != fresh.slots.len() {
            return Err(Diagnostic::new(
                DRV_CLAMP_CHECK,
                format!(
                    "forward clamp self-check: vertex table length {} differs from fresh rebuild {}",
                    self.slots.len(),
                    fresh.slots.len()
                ),
            ));
        }
        let n_verts = g.vlevel.len();
        let n_chunks = n_verts.div_ceil(CHECK_BLOCK);
        let mismatch = map_range(n_chunks, |c| {
            let lo = c * CHECK_BLOCK;
            let hi = (lo + CHECK_BLOCK).min(n_verts);
            for vi in lo..hi {
                let v = u32::try_from(vi).unwrap_or(NONE);
                if !g.is_live(v) {
                    continue;
                }
                let lvl = g.vlevel[vi];
                if lvl == NONE || lvl > check_lvl {
                    continue;
                }
                // The update goes from net to net, so the slot of an open pin (an output that
                // drives no net) is not kept up to date. Nothing is timed from it.
                if tm.vertex_net(VertexId(v)).is_none() {
                    continue;
                }
                if !self.slots[vi].matches(&fresh.slots[vi]) {
                    return Some(vi);
                }
            }
            None
        })
        .into_iter()
        .flatten()
        .min();
        if let Some(vi) = mismatch {
            let v = u32::try_from(vi).unwrap_or(NONE);
            let lvl = g.vlevel[vi];
            let vname = tm.name(VertexId(v));
            let c = self.slots[vi];
            let f = fresh.slots[vi];
            return Err(Diagnostic::new(
                DRV_CLAMP_CHECK,
                format!(
                    "forward clamp self-check mismatch at vertex {v} (`{vname}`, level {lvl} <= {check_lvl}): \
                     cached raw={:?} lim={} clamped={:?} changed={} key={}, \
                     fresh raw={:?} lim={} clamped={:?} changed={} key={}",
                    c.raw,
                    c.lim,
                    c.clamped,
                    c.changed,
                    c.key,
                    f.raw,
                    f.lim,
                    f.clamped,
                    f.changed,
                    f.key,
                ),
            ));
        }
        Ok(())
    }

    fn propagate_dirty(
        &mut self,
        rd: &DrcReader<'_>,
        calc: &StageCalc<'_>,
        dirty: BTreeMap<u32, Vec<u32>>,
        effective_max: u32,
    ) -> Result<(), Diagnostic> {
        let g = rd.drc.graph();
        let tm = rd.drc.timer();
        let mut queue = DirtyQueue {
            g,
            tm,
            dirty,
            deferred: &mut self.deferred,
            visits: BTreeMap::new(),
            effective_max,
            no_propagate: self.no_propagate,
        };
        while let Some((lvl, mut nets)) = queue.dirty.pop_first() {
            nets.sort_unstable();
            nets.dedup();
            let mut stage_nets = Vec::new();
            let mut raw_nets = Vec::new();
            for f in nets {
                let d = g.nets.driver[f as usize];
                if d == NONE {
                    continue;
                }
                let di = d as usize;
                // Keep driver vertices in sync with timer slew updates (`fresh` reads `tm.slew_ready`
                // on non-sink driver pins, where `lim` is infinite).
                if !self.slots[di].lim.is_finite() {
                    let d_raw = tm.slew_ready(VertexId(d), Scenario(0))?[El::Late.idx()];
                    self.slots[di].raw = d_raw;
                    self.slots[di].clamped = d_raw;
                    self.slots[di].changed = false;
                }
                // Only a data net is timed from clamped inputs; another net (a propagated clock)
                // takes the slews of the timer at its sinks.
                if rd.drc.net_kind(f) == NetKind::Data && has_changed_input_in(&self.slots, g, d) {
                    stage_nets.push(f);
                } else {
                    raw_nets.push(f);
                }
            }

            if !stage_nets.is_empty() {
                let stage_out = eval_stage_nets(rd, calc, &self.slots, &stage_nets)?;
                self.evals += stage_nets.len() as u64;
                for (&f, out) in stage_nets.iter().zip(stage_out) {
                    match out {
                        EvalOut::Values { sinks, slews } => {
                            for (&s, &new_s) in sinks.iter().zip(slews.iter()) {
                                let new_raw =
                                    tm.slew_ready(VertexId(s), Scenario(0))?[El::Late.idx()];
                                queue.apply_sink(&mut self.slots, lvl, s, new_s, new_raw);
                            }
                        }
                        EvalOut::UseRaw => raw_nets.push(f),
                    }
                }
            }
            for f in raw_nets {
                for &s in g.nets.sinks.row(f as usize) {
                    let new_raw = tm.slew_ready(VertexId(s), Scenario(0))?[El::Late.idx()];
                    queue.apply_sink(&mut self.slots, lvl, s, new_raw, new_raw);
                }
            }
        }
        Ok(())
    }

    fn refresh_inst_pins(
        &mut self,
        rd: &DrcReader<'_>,
        graph: &Graph,
        tm: &sc_timing::Timer,
        inst: InstId,
        init_values: bool,
    ) -> Result<(), Diagnostic> {
        for q in rd.design.pins_of(inst) {
            let Some(vid) = tm.pin_vertex(q) else {
                continue;
            };
            let vinfo = tm.vertex_info(vid);
            if vinfo.cell.is_none() {
                continue;
            }
            let vertex = vid.0;
            let vi = vertex as usize;
            if vi >= self.slots.len() {
                continue;
            }
            let key = tm.vertex_key(vid).unwrap_or(NONE);
            let lim = self.vertex_lim(rd, graph, vi);
            self.slots[vi].lim = lim;
            self.slots[vi].key = key;
            let is_data = tm
                .vertex_net(vid)
                .is_some_and(|f| rd.drc.net_kind(f) == NetKind::Data);
            if init_values || !is_data {
                let raw = tm.slew_ready(vid, Scenario(0))?[El::Late.idx()];
                let clamped = clamp_slew(raw, lim);
                self.slots[vi].raw = raw;
                self.slots[vi].clamped = clamped;
                self.slots[vi].changed = !same(clamped, raw);
            }
        }
        Ok(())
    }

    fn remap_on_renumber(&mut self, rd: &DrcReader<'_>, renumbers: u64) -> Result<(), Diagnostic> {
        let g = rd.drc.graph();
        let n_verts = g.vlevel.len();
        let mut old_pin = vec![NONE; rd.design.pins.len() as usize];
        let mut old_port = vec![NONE; rd.design.ports.len() as usize];
        for (old_v, slot) in self.slots.iter().enumerate() {
            let k = slot.key;
            if k == NONE {
                continue;
            }
            let ov = u32::try_from(old_v).unwrap_or(NONE);
            if (k & PORT_KEY_BIT) != 0 {
                let p = (k & !PORT_KEY_BIT) as usize;
                if p < old_port.len() {
                    old_port[p] = ov;
                }
            } else {
                let p = k as usize;
                if p < old_pin.len() {
                    old_pin[p] = ov;
                }
            }
        }

        let tm = rd.drc.timer();
        let margin = self.margin_factor;
        let old_slots = &self.slots;
        let mut new_slots = vec![UNINIT_SLOT; n_verts];
        fill_slots_parallel(&mut new_slots, 0, |vi, v| {
            if !g.is_live(v) {
                return Ok(UNINIT_SLOT);
            }
            let key = tm.vertex_key(VertexId(v));
            let old_v = key.and_then(|kv| {
                let ov = if (kv & PORT_KEY_BIT) != 0 {
                    old_port
                        .get((kv & !PORT_KEY_BIT) as usize)
                        .copied()
                        .unwrap_or(NONE)
                } else {
                    old_pin.get(kv as usize).copied().unwrap_or(NONE)
                };
                (ov != NONE).then_some(ov as usize)
            });
            if let Some(ov) = old_v {
                let mut slot = old_slots[ov];
                slot.key = key.unwrap_or(NONE);
                Ok(slot)
            } else {
                init_fresh_slot(rd, g, tm, margin, vi, v, key.unwrap_or(NONE))
            }
        })?;

        self.slots = new_slots;
        self.renumbers = renumbers;
        // A renumber keeps the levels (`Graph::renumber` copies them), so `deferred` stays keyed.
        Ok(())
    }

    fn vertex_lim(&self, rd: &DrcReader<'_>, g: &Graph, vi: usize) -> f64 {
        init_vertex_lim(
            rd,
            g,
            vi,
            u32::try_from(vi).unwrap_or(NONE),
            self.margin_factor,
        )
    }

    fn init_range(
        &mut self,
        rd: &DrcReader<'_>,
        start: usize,
        end: usize,
    ) -> Result<(), Diagnostic> {
        self.init_range_until(rd, start, end, u32::MAX)
    }

    fn init_range_until(
        &mut self,
        rd: &DrcReader<'_>,
        start: usize,
        end: usize,
        check_lvl: u32,
    ) -> Result<(), Diagnostic> {
        if end <= start {
            return Ok(());
        }
        let g = rd.drc.graph();
        let tm = rd.drc.timer();
        let margin = self.margin_factor;
        if self.slots.len() < end {
            self.slots.resize(end, UNINIT_SLOT);
        }
        fill_slots_parallel(&mut self.slots[start..end], start, |vi, v| {
            if !g.is_live(v) {
                return Ok(UNINIT_SLOT);
            }
            if check_lvl < u32::MAX
                && g.vlevel[vi] > check_lvl
                && !has_cut_fanout_to(g, vi, check_lvl)
            {
                return Ok(UNINIT_SLOT);
            }
            let key = tm.vertex_key(VertexId(v)).unwrap_or(NONE);
            init_fresh_slot(rd, g, tm, margin, vi, v, key)
        })
    }

    fn has_changed_input(&self, g: &Graph, d: u32) -> bool {
        has_changed_input_in(&self.slots, g, d)
    }
}

fn has_changed_input_in(slots: &[VertexSlot], g: &Graph, d: u32) -> bool {
    if d as usize >= g.fanin.rows() {
        return false;
    }
    g.fanin.row(d as usize).iter().any(|&a| {
        let ai = a.0 as usize;
        matches!(g.arcs.kind[ai], ArcKind::Cell(_))
            && !g.arcs.disabled[ai]
            && slots
                .get(g.arcs.from[ai] as usize)
                .is_some_and(|s| s.changed)
    })
}

fn eval_stage_nets(
    rd: &DrcReader<'_>,
    calc: &StageCalc<'_>,
    slots: &[VertexSlot],
    nets: &[u32],
) -> Result<Vec<EvalOut>, Diagnostic> {
    let g = rd.drc.graph();
    try_map_costed(
        nets,
        |&f| rd.drc.net_sinks(f) as u64 + 1,
        |_, &f| eval_one_stage_net(rd, calc, g, slots, f),
    )
}

fn has_cut_fanout_to(g: &Graph, vi: usize, check_lvl: u32) -> bool {
    vi < g.fanout.rows()
        && g.fanout.row(vi).iter().any(|&a| {
            let ai = a.0 as usize;
            g.arcs.cut[ai]
                && !g.arcs.disabled[ai]
                && g.vlevel
                    .get(g.arcs.to[ai] as usize)
                    .is_some_and(|&tl| tl != NONE && tl <= check_lvl)
        })
}

fn collect_inputs(
    rd: &DrcReader<'_>,
    g: &Graph,
    slots: &[VertexSlot],
    inst: InstId,
    cell: LibCellId,
    drv: u32,
) -> Vec<StageInput> {
    let active = active_cell_inputs(g, drv);
    if active.is_empty() {
        return Vec::new();
    }
    let master = rd.libs.master(cell);
    let tm = rd.drc.timer();
    let mut inputs = Vec::with_capacity(active.len());
    for q in rd.design.pins_of(inst) {
        let Some(vid) = tm.pin_vertex(q) else {
            continue;
        };
        let vinfo = tm.vertex_info(vid);
        if vinfo.cell.is_none()
            || master
                .pins
                .get(usize::from(vinfo.pin))
                .is_none_or(|p| p.direction != PinDirection::Input)
            || !active.contains(&vid.0)
        {
            continue;
        }
        let Some(slot) = slots.get(vid.0 as usize) else {
            continue;
        };
        inputs.push(StageInput {
            lib_pin: vinfo.pin,
            slew: slot.clamped,
        });
    }
    inputs
}

fn eval_one_stage_net(
    rd: &DrcReader<'_>,
    calc: &StageCalc<'_>,
    g: &Graph,
    slots: &[VertexSlot],
    f: u32,
) -> Result<EvalOut, Diagnostic> {
    let Some(ns) = rd.drc.net_stage(f, rd.at) else {
        return Ok(EvalOut::UseRaw);
    };
    let (Some((pin, cell, out_pin)), Some(at)) = (ns.driver, ns.at) else {
        return Ok(EvalOut::UseRaw);
    };
    let drv = g.nets.driver[f as usize];
    if drv == NONE {
        return Ok(EvalOut::UseRaw);
    }
    let inst = *rd.design.pins.inst.get(pin.raw());
    let inputs = collect_inputs(rd, g, slots, inst, cell, drv);
    if inputs.is_empty() {
        return Ok(EvalOut::UseRaw);
    }
    let tm = rd.drc.timer();

    let tree = calc.stage_tree(at, &ns.sinks)?;
    let mut sink_slews = vec![[f64::NAN; 2]; ns.sinks.len()];
    for mi in &inputs {
        let d = calc.driver_arc_detail_on(
            &tree,
            (cell, out_pin, drv),
            at,
            &ns.sinks,
            (mi.lib_pin, mi.slew),
        )?;
        for rf in 0..2 {
            for (sr, w) in sink_slews.iter_mut().zip(&d.sink[rf]) {
                sr[rf] = nan_max(sr[rf], w.slew_ps);
            }
        }
    }
    if sink_slews.iter().all(|s| s.iter().all(|x| x.is_nan())) {
        return Ok(EvalOut::UseRaw);
    }
    // Fill any sink that stays NaN with its raw timer slew so it is never NaN unless raw was.
    for (sr, &sv) in sink_slews.iter_mut().zip(&ns.sink_vertex) {
        if sr.iter().any(|x| x.is_nan()) {
            let raw = tm.slew_ready(VertexId(sv), Scenario(0))?[El::Late.idx()];
            for rf in 0..2 {
                if sr[rf].is_nan() {
                    sr[rf] = raw[rf];
                }
            }
        }
    }
    Ok(EvalOut::Values {
        sinks: Arc::from(ns.sink_vertex),
        slews: Arc::from(sink_slews),
    })
}

fn fill_slots_parallel(
    out: &mut [VertexSlot],
    start_offset: usize,
    slot: impl Fn(usize, u32) -> Result<VertexSlot, Diagnostic> + Sync,
) -> Result<(), Diagnostic> {
    let first_err: Mutex<Option<(usize, Diagnostic)>> = Mutex::new(None);
    for_chunks_mut(out, INIT_BLOCK, |chunk_off, chunk| {
        for (k, dst) in chunk.iter_mut().enumerate() {
            let vi = start_offset + chunk_off + k;
            let vertex = u32::try_from(vi).unwrap_or(NONE);
            match slot(vi, vertex) {
                Ok(s) => *dst = s,
                Err(d) => {
                    if let Ok(mut guard) = first_err.lock()
                        && guard.as_ref().is_none_or(|(prev, _)| vi < *prev)
                    {
                        *guard = Some((vi, d));
                    }
                    break;
                }
            }
        }
    });
    if let Ok(Some((_, d))) = first_err.into_inner() {
        return Err(d);
    }
    Ok(())
}

fn init_fresh_slot(
    rd: &DrcReader<'_>,
    g: &Graph,
    tm: &sc_timing::Timer,
    margin: f64,
    vi: usize,
    v: u32,
    key: u32,
) -> Result<VertexSlot, Diagnostic> {
    let raw = tm.slew_ready(VertexId(v), Scenario(0))?[El::Late.idx()];
    let lim = init_vertex_lim(rd, g, vi, v, margin);
    let clamped = clamp_slew(raw, lim);
    Ok(VertexSlot {
        raw,
        lim,
        clamped,
        key,
        changed: !same(clamped, raw),
    })
}

fn init_vertex_lim(rd: &DrcReader<'_>, g: &Graph, vi: usize, v: u32, margin_factor: f64) -> f64 {
    let is_sink = vi < g.fanin.rows()
        && g.fanin
            .row(vi)
            .iter()
            .any(|&a| matches!(g.arcs.kind[a.0 as usize], ArcKind::Net(_)));
    if !is_sink {
        return f64::INFINITY;
    }
    rd.drc
        .pin_transition_limit(rd.ix, VertexId(v))
        .map_or(f64::INFINITY, |x| x / margin_factor)
}

fn collect_inst_flats(rd: &DrcReader<'_>, design: &Design, inst: InstId, out: &mut Vec<u32>) {
    for q in design.pins_of(inst) {
        if let Some(n) = *design.pins.net.get(q.raw())
            && let Some(f) = rd.drc.flat_net(n)
        {
            out.push(f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::read::DrcBasis;
    use craft_db::{DesignPlacement, MasterRef, PlaceStatus};
    use craft_kernel::Job;
    use sc_libbuild::netlist_text::NetlistText;
    use sc_timing::{Estimator, TimingKnobs, WireKnobs};

    fn new_clamp_at(
        tm: &mut sc_timing::Timer,
        snap: &craft_db::Snapshot,
        at: &DesignPlacement,
    ) -> ClampState {
        let guard = tm.drc_ready(Scenario(0)).unwrap();
        let basis = DrcBasis::new(
            guard.ready(),
            &snap.design,
            snap.design.libs.as_deref().unwrap(),
            at,
            Some(50.0),
        );
        let rd = basis.reader();
        let calc = basis.model().unwrap();
        ClampState::new(&rd, &calc, 0.0, false, false).unwrap()
    }

    fn insert_test_buffer(db: &mut craft_db::Db, net_name: &str) -> (NetId, InstId) {
        let snap = db.snapshot();
        let libs = snap.design.libs.as_deref().unwrap().clone();
        let buf_cell = libs.cell("sky130_fd_sc_hd__buf_4").unwrap();
        let top = snap.design.top.unwrap();
        let w_net = (0..snap.design.nets.len())
            .map(NetId::new)
            .find(|&id| {
                snap.design.nets.is_alive(id) && snap.design.net_name(id).as_ref() == net_name
            })
            .unwrap();
        let load_pin = (0..snap.design.pins.len())
            .map(craft_core::id::PinId::new)
            .find(|&p| {
                *snap.design.pins.net.get(p.raw()) == Some(w_net)
                    && snap
                        .design
                        .names
                        .get(snap.design.pins.port.get(p.raw()).raw())
                        .as_ref()
                        == "A"
            })
            .unwrap();
        let mut txn = db.begin();
        let new_net = txn
            .add_net(craft_db::ROOT_SCOPE, "sc_buf_out", top)
            .unwrap();
        let buf = txn
            .add_inst(
                craft_db::ROOT_SCOPE,
                "sc_buf0",
                top,
                MasterRef::LibCell(buf_cell),
            )
            .unwrap();
        let pi = txn.add_pin(buf, "A").unwrap();
        let po = txn.add_pin(buf, "X").unwrap();
        txn.connect(pi, Some(w_net)).unwrap();
        txn.connect(po, Some(new_net)).unwrap();
        txn.connect(load_pin, Some(new_net)).unwrap();
        txn.place(
            buf,
            craft_core::geom::Point { x: 200_000, y: 0 },
            craft_core::geom::Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
        let _ = txn.commit("test_buf");
        (w_net, buf)
    }

    /// A buffer in `top` that takes `load` off its net: `(net, buffer)`.
    fn buffer_for(
        db: &mut craft_db::Db,
        name: &str,
        load: craft_core::id::PinId,
    ) -> (NetId, InstId) {
        let snap = db.snapshot();
        let libs = snap.design.libs.as_deref().unwrap().clone();
        let top = snap.design.top.unwrap();
        let net = (*snap.design.pins.net.get(load.raw())).unwrap();
        let mut txn = db.begin();
        let out = txn
            .add_net(craft_db::ROOT_SCOPE, &format!("{name}_x"), top)
            .unwrap();
        let buf = txn
            .add_inst(
                craft_db::ROOT_SCOPE,
                name,
                top,
                MasterRef::LibCell(libs.cell("sky130_fd_sc_hd__buf_4").unwrap()),
            )
            .unwrap();
        let pi = txn.add_pin(buf, "A").unwrap();
        let po = txn.add_pin(buf, "X").unwrap();
        txn.connect(pi, Some(net)).unwrap();
        txn.connect(po, Some(out)).unwrap();
        txn.connect(load, Some(out)).unwrap();
        txn.place(
            buf,
            craft_core::geom::Point { x: 200_000, y: 0 },
            craft_core::geom::Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
        let _ = txn.commit(name);
        (net, buf)
    }

    fn pin_of_inst(snap: &craft_db::Snapshot, inst: &str, port: &str) -> craft_core::id::PinId {
        let d = &snap.design;
        (0..d.pins.len())
            .map(craft_core::id::PinId::new)
            .find(|&p| {
                d.insts.is_alive(*d.pins.inst.get(p.raw()))
                    && d.inst_name(*d.pins.inst.get(p.raw())).as_ref() == inst
                    && d.names.get(d.pins.port.get(p.raw()).raw()).as_ref() == port
            })
            .unwrap()
    }

    /// A deferred net is found again after an edit across modules numbers the flat nets again.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one scenario: two commits and the check"
    )]
    fn deferred_nets_follow_a_renumbering_of_the_flat_nets() {
        let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let dir = std::path::Path::new(&root).join("tests/passes/repair_design");
        let sn =
            std::fs::read_to_string(dir.join("loads_in_two_child_modules_reuse_their_ports.sn"))
                .unwrap();
        // The library lines of a case, then two independent nets: `w0` in front of a child
        // `u0` and a load `c0`, `w1` in front of a child `u1` and a load `c1`.
        let mut text: String = sn
            .lines()
            .filter(|l| !l.starts_with("# "))
            .take_while(|l| !l.starts_with("sdc "))
            .collect::<Vec<_>>()
            .join("\n");
        text.push_str(
            "
sdc create_clock -name clk -period 10
sdc set_input_delay 0 -clock clk [get_ports {a b}]
sdc set_output_delay 0 -clock clk [get_ports {ya yb yc0 yc1 yd0 yd1}]
die 0 0 700000 100000
pin a 0 50000
pin b 0 60000
pin ya 100000 0
pin yb 103000 0
pin yc0 600000 0
pin yc1 600000 0
pin yd0 600000 0
pin yd1 600000 0
place d0 1000 50000
place d1 1000 60000
place u0/s0 100000 10000
place u1/s0 103000 50000
place c0 600000 10000
place c1 600000 50000
place e0 600000 90000
place e1 600000 70000
module ma (a, y0);
  input a;
  output y0;
  sky130_fd_sc_hd__inv_1 s0 (.A(a), .Y(y0));
endmodule
module mb (a, y0);
  input a;
  output y0;
  sky130_fd_sc_hd__inv_1 s0 (.A(a), .Y(y0));
endmodule
module top (a, b, ya, yb, yc0, yc1, yd0, yd1);
  input a;
  input b;
  output ya;
  output yb;
  output yc0;
  output yc1;
  output yd0;
  output yd1;
  wire w0;
  wire w1;
  sky130_fd_sc_hd__inv_4 d0 (.A(a), .Y(w0));
  sky130_fd_sc_hd__inv_4 d1 (.A(b), .Y(w1));
  ma u0 (.a(w0), .y0(ya));
  mb u1 (.a(w1), .y0(yb));
  sky130_fd_sc_hd__inv_1 c0 (.A(w0), .Y(yc0));
  sky130_fd_sc_hd__inv_1 c1 (.A(w1), .Y(yc1));
  sky130_fd_sc_hd__inv_1 e0 (.A(w0), .Y(yd0));
  sky130_fd_sc_hd__inv_1 e1 (.A(w1), .Y(yd1));
endmodule
",
        );
        let mut nt = NetlistText::read(&text, "hier.sn", &dir).unwrap();
        let tk = TimingKnobs::default().for_drc(true);
        let mut wk = WireKnobs::default();
        if let Some((r, c)) = nt.wire_rc() {
            wk.signal_r_kohm_per_um = r;
            wk.signal_c_ff_per_um = c;
        }
        let db = nt.db_mut();
        let job = Job::new(None);
        let mut para = Estimator::bounded(u32::MAX);
        let snap0 = db.snapshot();
        let at0 = DesignPlacement::of(db.id(), &snap0);
        let (mut tm, _) = sc_timing::Timer::from_db(db, &at0, &mut para, &tk, &wk, &job).unwrap();
        tm.set_limit_margin(sc_timing::drc::LimitMargin::NONE);
        tm.forward_ready(&job).unwrap();
        let mut st = new_clamp_at(&mut tm, &snap0, &at0);
        let empty_left = BTreeSet::new();

        // First commit: a buffer in front of a load in the top module; the level bound 0 defers
        // every net downstream of it.
        let c0 = pin_of_inst(&snap0, "c0", "A");
        let (net0, buf0) = buffer_for(db, "sc_b0", c0);
        let snap1 = db.snapshot();
        let at1 = DesignPlacement::of(db.id(), &snap1);
        tm.sync(db, &at1, &mut para, &job).unwrap();
        tm.forward_ready(&job).unwrap();
        {
            let guard = tm.drc_ready(Scenario(0)).unwrap();
            let basis = DrcBasis::new(
                guard.ready(),
                &snap1.design,
                snap1.design.libs.as_deref().unwrap(),
                &at1,
                Some(50.0),
            );
            let rd = basis.reader();
            let calc = basis.model().unwrap();
            st.update_after_commit(
                &rd,
                &calc,
                &CommitDelta {
                    edit_nets: &[net0],
                    left_out: &empty_left,
                    buffers: &[(buf0, craft_core::geom::Point { x: 200_000, y: 0 })],
                    resizes: &[],
                    moved: &[],
                },
                3,
            )
            .unwrap();
        }
        assert!(!st.deferred.is_empty(), "nothing was deferred");

        // Second commit: the pin of a child instance moves behind a buffer, which splits the
        // flat net across the hierarchy and numbers the flat nets again.
        let ua = pin_of_inst(&snap1, "u1", "a");
        let (net1, buf1) = buffer_for(db, "sc_b1", ua);
        let snap2 = db.snapshot();
        let at2 = DesignPlacement::of(db.id(), &snap2);
        tm.sync(db, &at2, &mut para, &job).unwrap();
        tm.forward_ready(&job).unwrap();
        assert!(tm.incr_stats().nets_renumbered > 0, "{:?}", tm.incr_stats());
        let guard = tm.drc_ready(Scenario(0)).unwrap();
        let basis = DrcBasis::new(
            guard.ready(),
            &snap2.design,
            snap2.design.libs.as_deref().unwrap(),
            &at2,
            Some(50.0),
        );
        let rd = basis.reader();
        let calc = basis.model().unwrap();
        st.update_after_commit(
            &rd,
            &calc,
            &CommitDelta {
                edit_nets: &[net1],
                left_out: &empty_left,
                buffers: &[(buf1, craft_core::geom::Point { x: 200_000, y: 0 })],
                resizes: &[],
                moved: &[],
            },
            u32::MAX,
        )
        .unwrap();
        st.check_matches(&rd, &calc, u32::MAX).unwrap();
    }

    #[test]
    fn remap_on_renumber_matches_fresh_clamp_state() {
        let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let dir = std::path::Path::new(&root).join("tests/passes/repair_design");
        let sn = std::fs::read_to_string(dir.join("a_long_wire_gets_repeaters.sn")).unwrap();
        let text: String = sn
            .lines()
            .filter(|l| !l.starts_with("# "))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let mut nt = NetlistText::read(&text, "a_long_wire_gets_repeaters.sn", &dir).unwrap();
        let tk = TimingKnobs {
            overflow_rebuild: 0.0,
            level_spare: 0.0,
            ..TimingKnobs::default()
        };
        let mut wk = WireKnobs::default();
        if let Some((r, c)) = nt.wire_rc() {
            wk.signal_r_kohm_per_um = r;
            wk.signal_c_ff_per_um = c;
        }
        let db = nt.db_mut();
        let job = Job::new(None);
        let mut para = Estimator::bounded(u32::MAX);
        let snap0 = db.snapshot();
        let at0 = DesignPlacement::of(db.id(), &snap0);
        let (mut tm, _) = sc_timing::Timer::from_db(db, &at0, &mut para, &tk, &wk, &job).unwrap();
        tm.set_limit_margin(sc_timing::drc::LimitMargin::NONE);
        tm.forward_ready(&job).unwrap();
        let mut st = new_clamp_at(&mut tm, &snap0, &at0);

        let (w_net, buf) = insert_test_buffer(db, "w0");
        let snap1 = db.snapshot();
        let at1 = DesignPlacement::of(db.id(), &snap1);
        tm.sync(db, &at1, &mut para, &job).unwrap();
        tm.forward_ready(&job).unwrap();
        assert_eq!(tm.incr_stats().renumbers, 1);

        let fresh = new_clamp_at(&mut tm, &snap1, &at1);
        {
            let guard = tm.drc_ready(Scenario(0)).unwrap();
            let basis = DrcBasis::new(
                guard.ready(),
                &snap1.design,
                snap1.design.libs.as_deref().unwrap(),
                &at1,
                Some(50.0),
            );
            let rd = basis.reader();
            let calc = basis.model().unwrap();
            let bufs = [(buf, craft_core::geom::Point { x: 200_000, y: 0 })];
            let empty_left = BTreeSet::new();
            st.update_after_commit(
                &rd,
                &calc,
                &CommitDelta {
                    edit_nets: &[w_net],
                    left_out: &empty_left,
                    buffers: &bufs,
                    resizes: &[],
                    moved: &[],
                },
                u32::MAX,
            )
            .unwrap();
        }
        assert_eq!(st.renumbers, 1);
        let g = tm.graph();
        let mut sinks_checked = 0usize;
        for v in 0..g.vlevel.len() {
            let is_sink = g.is_live(u32::try_from(v).unwrap())
                && v < g.fanin.rows()
                && g.fanin
                    .row(v)
                    .iter()
                    .any(|&a| matches!(g.arcs.kind[a.0 as usize], ArcKind::Net(_)));
            if !is_sink {
                continue;
            }
            sinks_checked += 1;
            let vname = tm.name(VertexId(u32::try_from(v).unwrap()));
            assert_eq!(
                st.slots[v].raw.map(f64::to_bits),
                fresh.slots[v].raw.map(f64::to_bits),
                "raw at {v} ({vname})"
            );
            assert_eq!(
                st.slots[v].lim.to_bits(),
                fresh.slots[v].lim.to_bits(),
                "lim at {v} ({vname})"
            );
            assert_eq!(
                st.slots[v].clamped.map(f64::to_bits),
                fresh.slots[v].clamped.map(f64::to_bits),
                "clamped at {v} ({vname})"
            );
            assert_eq!(
                st.slots[v].changed, fresh.slots[v].changed,
                "changed at {v} ({vname})"
            );
        }
        assert!(sinks_checked >= 3, "expected at least 3 sinks checked");
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one scenario: the edit, the stale state and the check that catches it"
    )]
    fn update_after_commit_seeds_moved_neighbour_nets_and_self_check_catches_stale() {
        let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let dir = std::path::Path::new(&root).join("tests/passes/repair_design");
        let sn = std::fs::read_to_string(dir.join("a_long_wire_gets_repeaters.sn")).unwrap();
        let text: String = sn
            .lines()
            .filter(|l| !l.starts_with("# "))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let mut nt = NetlistText::read(&text, "a_long_wire_gets_repeaters.sn", &dir).unwrap();
        let tk = TimingKnobs::default().for_drc(true);
        let mut wk = WireKnobs::default();
        if let Some((r, c)) = nt.wire_rc() {
            wk.signal_r_kohm_per_um = r;
            wk.signal_c_ff_per_um = c;
        }
        let db = nt.db_mut();
        let job = Job::new(None);
        let mut para = Estimator::bounded(u32::MAX);
        let snap0 = db.snapshot();
        let at0 = DesignPlacement::of(db.id(), &snap0);
        let (mut tm, _) = sc_timing::Timer::from_db(db, &at0, &mut para, &tk, &wk, &job).unwrap();
        tm.set_limit_margin(sc_timing::drc::LimitMargin::NONE);
        tm.forward_ready(&job).unwrap();
        let mut st = new_clamp_at(&mut tm, &snap0, &at0);

        let moved_inst = (0..snap0.design.insts.len())
            .map(InstId::new)
            .find(|&id| {
                snap0.design.insts.is_alive(id) && snap0.design.inst_name(id).as_ref() == "s0"
            })
            .unwrap();
        let mut txn = db.begin();
        txn.place(
            moved_inst,
            craft_core::geom::Point {
                x: 500_000,
                y: 50_000,
            },
            craft_core::geom::Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
        let _ = txn.commit("move_neighbour");
        let snap1 = db.snapshot();
        let at1 = DesignPlacement::of(db.id(), &snap1);
        tm.sync(db, &at1, &mut para, &job).unwrap();
        tm.forward_ready(&job).unwrap();

        let guard = tm.drc_ready(Scenario(0)).unwrap();
        let basis = DrcBasis::new(
            guard.ready(),
            &snap1.design,
            snap1.design.libs.as_deref().unwrap(),
            &at1,
            Some(50.0),
        );
        let rd = basis.reader();
        let calc = basis.model().unwrap();

        // Missing `moved_inst` leaves the sink slew stale and self-check rejects it with OPT0135.
        let empty_left = BTreeSet::new();
        st.update_after_commit(
            &rd,
            &calc,
            &CommitDelta {
                edit_nets: &[],
                left_out: &empty_left,
                buffers: &[],
                resizes: &[],
                moved: &[],
            },
            u32::MAX,
        )
        .unwrap();
        // The restricted check (a finite level bound) sees the stale sink as well.
        let err = st.check_matches(&rd, &calc, 2).unwrap_err();
        assert_eq!(err.code().as_str(), "OPT0135", "{}", err.message);
        let err = st.check_matches(&rd, &calc, u32::MAX).unwrap_err();
        assert_eq!(err.code().as_str(), "OPT0135", "{}", err.message);

        // Passing `moved_inst` updates the moved neighbour's net so self-check matches bit for bit.
        st.update_after_commit(
            &rd,
            &calc,
            &CommitDelta {
                edit_nets: &[],
                left_out: &empty_left,
                buffers: &[],
                resizes: &[],
                moved: &[moved_inst],
            },
            u32::MAX,
        )
        .unwrap();
        // The fresh rebuild also matches bit for bit under a finite level bound.
        st.check_matches(&rd, &calc, u32::MAX).unwrap();
        st.check_matches(&rd, &calc, 2).unwrap();
    }
}
