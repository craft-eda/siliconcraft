//! Forward-clamped slew state for [`super::RepairDesign`].
//!
//! Computes the forward-pass slew clamping of the published design-rule repair without modifying
//! the timer: every sink pin whose slew exceeds its unmargined transition limit is clamped to that
//! limit on both edges, and downstream combinational gates whose inputs are clamped or changed are
//! re-evaluated in level order with one `StageTree` build per net.
//!
//! Built once at the start of the pass in parallel per topological level, then updated incrementally
//! across edits in the dirty cone of each commit (rebuilding only on a graph renumber or rebuild).
//! Every read of `open` and `facts` is O(1) in the vertex count and deterministic across thread
//! counts.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, NetId};
use sc_db::Design;
use sc_db::library::PinDirection;
use sc_kernel::{try_map, try_map_costed};
use sc_timing::Scenario;
use sc_timing::drc::NetKind;
use sc_timing::graph::{ArcKind, Graph, NONE};
use sc_timing::stage::StageCalc;
use sc_timing::types::{El, VertexId};

use super::net::{active_cell_inputs, nan_max, same};
use crate::engine::read::DrcReader;
use crate::plan::ResizePlan;

const INIT_BLOCK: usize = 1024;
const PORT_KEY_BIT: u32 = 0x8000_0000;

type SlotPart = (Vec<[f64; 2]>, Vec<f64>, Vec<[f64; 2]>, Vec<bool>, Vec<u32>);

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
    pub left_out: &'a [usize],
    pub buffers: &'a [(InstId, sc_core::geom::Point)],
    pub resizes: &'a [ResizePlan],
}

/// Cached forward-clamped late slews per graph vertex across `RepairDesign` waves.
pub(super) struct ClampState {
    raw: Vec<[f64; 2]>,
    lim: Vec<f64>,
    clamped: Vec<[f64; 2]>,
    changed: Vec<bool>,
    keys: Vec<u32>,
    rebuilds: u64,
    renumbers: u64,
    margin_factor: f64,
    no_clamp: bool,
    pub evals: u64,
}

impl ClampState {
    /// Builds the initial forward-clamped slew table for the current timer state.
    pub(super) fn new(
        rd: &DrcReader<'_>,
        calc: &StageCalc<'_>,
        timer_slew_margin: f64,
        no_clamp: bool,
    ) -> Result<Self, Diagnostic> {
        let margin_factor = 1.0 - timer_slew_margin / 100.0;
        let mut st = ClampState {
            raw: Vec::new(),
            lim: Vec::new(),
            clamped: Vec::new(),
            changed: Vec::new(),
            keys: Vec::new(),
            rebuilds: 0,
            renumbers: 0,
            margin_factor,
            no_clamp,
            evals: 0,
        };
        if no_clamp {
            let stats = rd.drc.incr_stats();
            st.rebuilds = stats.rebuilds;
            st.renumbers = stats.renumbers;
        } else {
            st.rebuild(rd, calc)?;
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
        if !self.no_clamp && idx < self.raw.len() {
            return Ok((self.raw[idx], self.clamped[idx]));
        }
        let raw = rd.drc.timer().slew_ready(VertexId(v), Scenario(0))?[El::Late.idx()];
        Ok((raw, raw))
    }

    /// Rebuilds all vertex entries and propagates clamped slews across all data nets.
    pub(super) fn rebuild(
        &mut self,
        rd: &DrcReader<'_>,
        calc: &StageCalc<'_>,
    ) -> Result<(), Diagnostic> {
        let g = rd.drc.graph();
        let n_verts = g.vlevel.len();
        self.raw.clear();
        self.lim.clear();
        self.clamped.clear();
        self.changed.clear();
        self.keys.clear();
        self.init_range(rd, 0, n_verts)?;

        let mut dirty: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for f in 0..rd.drc.net_count() {
            if rd.drc.net_kind(f) != NetKind::Data {
                continue;
            }
            let d = g.nets.driver[f as usize];
            if d != NONE && self.has_changed_input(g, d) {
                let lvl = rd.drc.net_level(f).unwrap_or(0);
                dirty.entry(lvl).or_default().insert(f);
            }
        }
        self.propagate_dirty(rd, calc, dirty, u32::MAX)?;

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
        let stats = rd.drc.incr_stats();
        if stats.rebuilds != self.rebuilds {
            return self.rebuild(rd, calc);
        }
        let g = rd.drc.graph();
        let mut prev_verts = usize::MAX;
        if stats.renumbers == self.renumbers {
            let n_verts = g.vlevel.len();
            let old_verts = self.raw.len();
            prev_verts = old_verts;
            if n_verts > old_verts {
                self.init_range(rd, old_verts, n_verts)?;
            }
        } else {
            self.remap_on_renumber(rd, stats.renumbers)?;
        }

        // Refresh limits on input pins of resized cells (cell change can change pin max_transition)
        // and initialize new buffer pins (including recycled spare slots).
        let tm = rd.drc.timer();
        for r in delta.resizes {
            self.refresh_inst_pins(rd, g, tm, r.inst, false, prev_verts)?;
        }
        for &(b, _) in delta.buffers {
            self.refresh_inst_pins(rd, g, tm, b, true, prev_verts)?;
        }

        let mut seed_flats: BTreeSet<u32> = BTreeSet::new();
        for (k, &net) in delta.edit_nets.iter().enumerate() {
            if !delta.left_out.contains(&k)
                && let Some(f) = rd.drc.flat_net(net)
            {
                seed_flats.insert(f);
            }
        }
        for &(b, _) in delta.buffers {
            collect_inst_flats(rd, rd.design, b, &mut seed_flats);
        }
        for r in delta.resizes {
            collect_inst_flats(rd, rd.design, r.inst, &mut seed_flats);
        }
        if seed_flats.is_empty() {
            return Ok(());
        }

        let effective_max = if rd.drc.has_latches() {
            u32::MAX
        } else {
            max_lvl
        };
        let mut dirty: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for f in seed_flats {
            if rd.drc.net_kind(f) != NetKind::Data || g.nets.driver[f as usize] == NONE {
                continue;
            }
            let lvl = rd.drc.net_level(f).unwrap_or(0);
            if lvl <= effective_max {
                dirty.entry(lvl).or_default().insert(f);
            }
        }
        self.propagate_dirty(rd, calc, dirty, effective_max)
    }

    fn propagate_dirty(
        &mut self,
        rd: &DrcReader<'_>,
        calc: &StageCalc<'_>,
        mut dirty: BTreeMap<u32, BTreeSet<u32>>,
        effective_max: u32,
    ) -> Result<(), Diagnostic> {
        let g = rd.drc.graph();
        let mut visits: BTreeMap<u32, u8> = BTreeMap::new();
        while let Some((lvl, set)) = dirty.pop_first() {
            let mut stage_nets = Vec::new();
            let mut raw_nets = Vec::new();
            for f in set {
                if rd.drc.net_kind(f) != NetKind::Data {
                    continue;
                }
                let d = g.nets.driver[f as usize];
                if d == NONE {
                    continue;
                }
                if self.has_changed_input(g, d) {
                    stage_nets.push(f);
                } else {
                    raw_nets.push(f);
                }
            }

            let tm = rd.drc.timer();
            let mut updates: Vec<(u32, [f64; 2], Option<[f64; 2]>)> = Vec::new();
            let mut evaluated_nets: BTreeSet<u32> = BTreeSet::new();
            if !stage_nets.is_empty() {
                for (f, sinks, slews) in self.eval_stage_nets(rd, calc, &stage_nets)? {
                    evaluated_nets.insert(f);
                    for (s, new_s) in sinks.into_iter().zip(slews) {
                        updates.push((s, new_s, None));
                    }
                }
                // Any net skipped by `eval_stage_nets` falls back to its raw timer slew.
                for &f in &stage_nets {
                    if !evaluated_nets.contains(&f) {
                        raw_nets.push(f);
                    }
                }
            }
            for f in raw_nets {
                for &s in g.nets.sinks.row(f as usize) {
                    let new_raw = tm.slew_ready(VertexId(s), Scenario(0))?[El::Late.idx()];
                    updates.push((s, new_raw, Some(new_raw)));
                }
            }

            for (s, new_s, known_raw) in updates {
                let si = s as usize;
                let new_raw = match known_raw {
                    Some(r) => r,
                    None => tm.slew_ready(VertexId(s), Scenario(0))?[El::Late.idx()],
                };
                let new_c = clamp_slew(new_s, self.lim[si]);
                let new_chg = !same(new_c, new_raw);
                if !same(new_raw, self.raw[si])
                    || !same(new_c, self.clamped[si])
                    || new_chg != self.changed[si]
                {
                    self.raw[si] = new_raw;
                    self.clamped[si] = new_c;
                    self.changed[si] = new_chg;
                    for &a in g.fanout.row(si) {
                        let ai = a.0 as usize;
                        if !matches!(g.arcs.kind[ai], ArcKind::Cell(_)) || g.arcs.disabled[ai] {
                            continue;
                        }
                        let drv = g.arcs.to[ai];
                        let Some(f_out) = tm.vertex_net(VertexId(drv)) else {
                            continue;
                        };
                        if tm.net_kind(f_out) != NetKind::Data {
                            continue;
                        }
                        let out_lvl = tm.net_level(f_out).unwrap_or(0);
                        if out_lvl <= effective_max
                            && (out_lvl > lvl
                                || (g.arcs.cut[ai] && *visits.get(&f_out).unwrap_or(&0) < 2))
                        {
                            if out_lvl <= lvl {
                                *visits.entry(f_out).or_insert(0) += 1;
                            }
                            dirty.entry(out_lvl).or_default().insert(f_out);
                        }
                    }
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
        prev_verts: usize,
    ) -> Result<(), Diagnostic> {
        for q in rd.design.pins_of(inst) {
            let Some(lp) = rd.drc.leaf_pin(Scenario(0), q, rd.at) else {
                continue;
            };
            let vi = lp.vertex as usize;
            if vi >= self.lim.len() {
                continue;
            }
            let vertex = lp.vertex;
            let key = tm.vertex_key(VertexId(vertex)).unwrap_or(NONE);
            let lim = self.vertex_lim(rd, graph, vi);
            self.lim[vi] = lim;
            let fresh_slot = init_values && (vi >= prev_verts || self.keys[vi] != key);
            self.keys[vi] = key;
            if fresh_slot {
                // Leave pre-commit slews as `-inf` so the upcoming `dirty` walk detects a change
                // and propagates this new buffer's output net.
                self.raw[vi] = [f64::NEG_INFINITY; 2];
                self.clamped[vi] = [f64::NEG_INFINITY; 2];
                self.changed[vi] = false;
            } else if !init_values {
                // Clock or non-data pins are skipped by `dirty`; update them in place when resized.
                let is_data = tm
                    .vertex_net(VertexId(vertex))
                    .is_some_and(|f| rd.drc.net_kind(f) == NetKind::Data);
                if !is_data {
                    let raw = tm.slew_ready(VertexId(vertex), Scenario(0))?[El::Late.idx()];
                    let clamped = clamp_slew(raw, lim);
                    self.raw[vi] = raw;
                    self.clamped[vi] = clamped;
                    self.changed[vi] = !same(clamped, raw);
                }
            }
        }
        Ok(())
    }

    fn remap_on_renumber(&mut self, rd: &DrcReader<'_>, renumbers: u64) -> Result<(), Diagnostic> {
        let g = rd.drc.graph();
        let n_verts = g.vlevel.len();
        let mut old_pin = vec![NONE; rd.design.pins.len() as usize];
        let mut old_port = vec![NONE; rd.design.ports.len() as usize];
        for (old_v, &k) in self.keys.iter().enumerate() {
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
        let parts = build_slot_parts(0, n_verts, |vi, v| {
            if !g.is_live(v) {
                return Ok(([f64::NAN; 2], f64::INFINITY, [f64::NAN; 2], false, NONE));
            }
            let k = tm.vertex_key(VertexId(v));
            let old_v = k.and_then(|kv| {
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
                Ok((
                    self.raw[ov],
                    self.lim[ov],
                    self.clamped[ov],
                    self.changed[ov],
                    k.unwrap_or(NONE),
                ))
            } else {
                let l = init_vertex_lim(rd, g, vi, v, margin);
                Ok((
                    [f64::NEG_INFINITY; 2],
                    l,
                    [f64::NEG_INFINITY; 2],
                    false,
                    k.unwrap_or(NONE),
                ))
            }
        })?;

        self.raw.clear();
        self.lim.clear();
        self.clamped.clear();
        self.changed.clear();
        self.keys.clear();
        self.extend_parts(n_verts, parts);
        self.renumbers = renumbers;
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
        if end <= start {
            return Ok(());
        }
        let g = rd.drc.graph();
        let tm = rd.drc.timer();
        let margin = self.margin_factor;
        let parts = build_slot_parts(start, end, |vi, v| {
            if !g.is_live(v) {
                return Ok(([f64::NAN; 2], f64::INFINITY, [f64::NAN; 2], false, NONE));
            }
            let r = tm.slew_ready(VertexId(v), Scenario(0))?[El::Late.idx()];
            let l = init_vertex_lim(rd, g, vi, v, margin);
            let c = clamp_slew(r, l);
            Ok((
                r,
                l,
                c,
                !same(c, r),
                tm.vertex_key(VertexId(v)).unwrap_or(NONE),
            ))
        })?;
        self.extend_parts(end - start, parts);
        Ok(())
    }

    fn extend_parts(&mut self, add: usize, parts: Vec<SlotPart>) {
        self.raw.reserve(add);
        self.lim.reserve(add);
        self.clamped.reserve(add);
        self.changed.reserve(add);
        self.keys.reserve(add);
        for (r, l, c, chg, k) in parts {
            self.raw.extend(r);
            self.lim.extend(l);
            self.clamped.extend(c);
            self.changed.extend(chg);
            self.keys.extend(k);
        }
    }

    fn has_changed_input(&self, g: &Graph, d: u32) -> bool {
        if d as usize >= g.fanin.rows() {
            return false;
        }
        g.fanin.row(d as usize).iter().any(|&a| {
            let ai = a.0 as usize;
            matches!(g.arcs.kind[ai], ArcKind::Cell(_))
                && !g.arcs.disabled[ai]
                && self
                    .changed
                    .get(g.arcs.from[ai] as usize)
                    .copied()
                    .unwrap_or(false)
        })
    }

    #[allow(
        clippy::type_complexity,
        reason = "parallel per-net stage evaluation result"
    )]
    fn eval_stage_nets(
        &mut self,
        rd: &DrcReader<'_>,
        calc: &StageCalc<'_>,
        nets: &[u32],
    ) -> Result<Vec<(u32, Vec<u32>, Vec<[f64; 2]>)>, Diagnostic> {
        self.evals += nets.len() as u64;
        let g = rd.drc.graph();
        let design = rd.design;
        let clamped = &self.clamped;
        let results = try_map_costed(
            nets,
            |&f| rd.drc.net_sinks(f) as u64 + 1,
            |_, &f| {
                let Some(ns) = rd.drc.net_stage(f, rd.at) else {
                    return Ok(None);
                };
                let (Some((pin, cell, out_pin)), Some(at)) = (ns.driver, ns.at) else {
                    return Ok(None);
                };
                let drv = g.nets.driver[f as usize];
                if drv == NONE {
                    return Ok(None);
                }
                let inst = *design.pins.inst.get(pin.raw());
                let master = rd.libs.master(cell);
                let active = active_cell_inputs(g, drv);
                if active.is_empty() {
                    return Ok(None);
                }
                let tree = calc.stage_tree(at, &ns.sinks)?;
                let mut sink_slews = vec![[f64::NAN; 2]; ns.sinks.len()];
                let mut any_arc = false;
                for q in design.pins_of(inst) {
                    let Some(lp) = rd.drc.leaf_pin(Scenario(0), q, rd.at) else {
                        continue;
                    };
                    if master
                        .pins
                        .get(usize::from(lp.lib_pin))
                        .is_none_or(|p| p.direction != PinDirection::Input)
                    {
                        continue;
                    }
                    if !active.contains(&lp.vertex) {
                        continue;
                    }
                    let Some(&in_slew) = clamped.get(lp.vertex as usize) else {
                        continue;
                    };
                    let d = calc.driver_arc_detail_on(
                        &tree,
                        (cell, out_pin, drv),
                        at,
                        &ns.sinks,
                        (lp.lib_pin, in_slew),
                    )?;
                    any_arc = true;
                    for rf in 0..2 {
                        for (sr, w) in sink_slews.iter_mut().zip(&d.sink[rf]) {
                            sr[rf] = nan_max(sr[rf], w.slew_ps);
                        }
                    }
                }
                if !any_arc || sink_slews.iter().all(|s| s.iter().all(|x| x.is_nan())) {
                    return Ok(None);
                }
                // Fill any sink that stays NaN with its raw timer slew so it is never NaN unless raw was.
                for (sr, &sv) in sink_slews.iter_mut().zip(&ns.sink_vertex) {
                    if sr.iter().any(|x| x.is_nan()) {
                        let raw =
                            rd.drc.timer().slew_ready(VertexId(sv), Scenario(0))?[El::Late.idx()];
                        for rf in 0..2 {
                            if sr[rf].is_nan() {
                                sr[rf] = raw[rf];
                            }
                        }
                    }
                }
                Ok(Some((f, ns.sink_vertex, sink_slews)))
            },
        )?;
        Ok(results.into_iter().flatten().collect())
    }
}

fn build_slot_parts(
    start: usize,
    end: usize,
    slot: impl Fn(usize, u32) -> Result<([f64; 2], f64, [f64; 2], bool, u32), Diagnostic> + Sync,
) -> Result<Vec<SlotPart>, Diagnostic> {
    let blocks: Vec<(usize, usize)> = (start..end)
        .step_by(INIT_BLOCK)
        .map(|lo| (lo, (lo + INIT_BLOCK).min(end)))
        .collect();
    try_map(&blocks, |_, &(lo, hi)| {
        let len = hi - lo;
        let mut raw_v = Vec::with_capacity(len);
        let mut lim_v = Vec::with_capacity(len);
        let mut clamp_v = Vec::with_capacity(len);
        let mut chg_v = Vec::with_capacity(len);
        let mut key_v = Vec::with_capacity(len);
        for vi in lo..hi {
            let vertex = u32::try_from(vi).unwrap_or(NONE);
            let (raw, lim, clamped, chg, key) = slot(vi, vertex)?;
            raw_v.push(raw);
            lim_v.push(lim);
            clamp_v.push(clamped);
            chg_v.push(chg);
            key_v.push(key);
        }
        Ok((raw_v, lim_v, clamp_v, chg_v, key_v))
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

fn collect_inst_flats(rd: &DrcReader<'_>, design: &Design, inst: InstId, out: &mut BTreeSet<u32>) {
    for q in design.pins_of(inst) {
        if let Some(n) = *design.pins.net.get(q.raw())
            && let Some(f) = rd.drc.flat_net(n)
        {
            out.insert(f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::read::DrcBasis;
    use sc_db::{DesignPlacement, MasterRef, PlaceStatus};
    use sc_kernel::Job;
    use sc_libbuild::netlist_text::NetlistText;
    use sc_timing::{Estimator, TimingKnobs, WireKnobs};

    fn new_clamp_at(
        tm: &mut sc_timing::Timer,
        snap: &sc_db::Snapshot,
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
        ClampState::new(&rd, &calc, 0.0, false).unwrap()
    }

    fn insert_test_buffer(db: &mut sc_db::Db, net_name: &str) -> (NetId, InstId) {
        let snap = db.snapshot();
        let libs = snap.design.libs.as_deref().unwrap().clone();
        let buf_cell = libs.cell("sky130_fd_sc_hd__buf_4").unwrap();
        let top = snap.design.top.unwrap();
        let w_net = (0..snap.design.nets.len())
            .map(NetId::new)
            .find(|&id| {
                snap.design.nets.is_alive(id)
                    && snap
                        .design
                        .names
                        .get(snap.design.nets.name.get(id.raw()).raw())
                        .as_ref()
                        == net_name
            })
            .unwrap();
        let load_pin = (0..snap.design.pins.len())
            .map(sc_core::id::PinId::new)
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
        let new_net = txn.add_net("sc_buf_out", top).unwrap();
        let buf = txn
            .add_inst("sc_buf0", top, MasterRef::LibCell(buf_cell))
            .unwrap();
        let pi = txn.add_pin(buf, "A").unwrap();
        let po = txn.add_pin(buf, "X").unwrap();
        txn.connect(pi, Some(w_net)).unwrap();
        txn.connect(po, Some(new_net)).unwrap();
        txn.connect(load_pin, Some(new_net)).unwrap();
        txn.place(
            buf,
            sc_core::geom::Point { x: 200_000, y: 0 },
            sc_core::geom::Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
        let _ = txn.commit("test_buf");
        (w_net, buf)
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
            let bufs = [(buf, sc_core::geom::Point { x: 200_000, y: 0 })];
            st.update_after_commit(
                &rd,
                &calc,
                &CommitDelta {
                    edit_nets: &[w_net],
                    left_out: &[],
                    buffers: &bufs,
                    resizes: &[],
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
                st.raw[v].map(f64::to_bits),
                fresh.raw[v].map(f64::to_bits),
                "raw at {v} ({vname})"
            );
            assert_eq!(
                st.lim[v].to_bits(),
                fresh.lim[v].to_bits(),
                "lim at {v} ({vname})"
            );
            assert_eq!(
                st.clamped[v].map(f64::to_bits),
                fresh.clamped[v].map(f64::to_bits),
                "clamped at {v} ({vname})"
            );
            assert_eq!(st.changed[v], fresh.changed[v], "changed at {v} ({vname})");
        }
        assert!(sinks_checked >= 3, "expected at least 3 sinks checked");
    }
}
