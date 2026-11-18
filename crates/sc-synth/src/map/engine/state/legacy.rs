//! The timed cover of the engine as it was before the delay objectives (`map/timed.rs`): kept for
//! one change so that a test can compare the two on the same inputs, then removed.

#![allow(
    clippy::cast_possible_truncation,
    clippy::expect_used,
    clippy::too_many_arguments,
    clippy::many_single_char_names,
    dead_code,
    reason = "a copy of the code it compares with"
)]

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId};
use sc_core::id::LibCellId;

use super::super::cands::{Kind, Packed};
use super::super::ledger::Ledger;
use super::super::objective::Objective;
use super::super::{CoverInput, CoverResult, EngineStats};
use super::*;

const INF: f64 = f64::INFINITY;
use crate::codes::{SYN0411, SYN0413};
use crate::map::cover::{Cover, CoverTiming, Relax, Timed};
use crate::map::delay::{FS_INF, Fs, MatchDelay, add, node_load, sink_pins, sinks_of, sub};

/// The cover under required times: the area-flow and the exact passes under the arrivals of
/// `timed`, priced by `obj`.
pub(in crate::map) fn timed_cover_c<O: Objective<Value = f64>>(
    input: &CoverInput<'_>,
    timed: &Timed<'_>,
    obj: &O,
) -> Result<CoverResult, Diagnostic> {
    let CoverInput {
        ir,
        module: m,
        cuts,
        lib,
        demands,
        groups,
        exact,
        flop_qn,
        chunk_cost,
        ..
    } = *input;
    let (mut st, mut led) = State::new(
        ir,
        cuts,
        lib,
        demands,
        groups,
        flop_qn,
        obj,
        chunk_cost,
        DELAY_VISIT,
    );
    let mut t = Clock::new(&st, ir, lib, demands, timed);
    st.flow_timed_c(&mut led, &mut t, true);
    if let Some(d) = demands
        .iter()
        .find(|d| !st.ok[st.loc(d.node().raw())][usize::from(d.is_compl())])
    {
        let d = *d;
        st.flow(&mut led);
        if st.ok[st.loc(d.node().raw())][usize::from(d.is_compl())] {
            return Err(st.no_delay_c(ir, m, &t, d));
        }
        return Err(st.explain(ir, m, cuts, lib, d));
    }
    st.select(&mut led, demands);
    st.forward_c(&mut led, &mut t);
    let (required, relaxed, latest_miss) = st.relax_c(&t, demands, timed);
    let mut worst = vec![st.worst_c(&t, demands)];
    st.backward_c(&mut led, &mut t, &required);
    st.flow_timed_c(&mut led, &mut t, false);
    st.select(&mut led, demands);
    let mut passes = vec![st.objective(&led)];
    st.forward_c(&mut led, &mut t);
    st.check_c(ir, m, &t, &required, "the area-flow pass")?;
    worst.push(st.worst_c(&t, demands));
    for i in 0..exact {
        st.backward_c(&mut led, &mut t, &required);
        st.exact_timed_c(&mut led, &mut t);
        passes.push(st.objective(&led));
        st.forward_c(&mut led, &mut t);
        st.check_c(ir, m, &t, &required, &format!("exact pass {}", i + 1))?;
        worst.push(st.worst_c(&t, demands));
    }
    let (gates, wires, flop_qn) = st.emit(&led);
    let arrival = demands
        .iter()
        .map(|d| (*d, t.arr[st.loc(d.node().raw())][usize::from(d.is_compl())]))
        .collect();
    let cell_area = st.cell_area(&led, lib);
    let objective = st.objective(&led);
    let cover = Cover {
        gates,
        wires,
        flop_qn,
        area: cell_area,
        objective_passes: passes,
        timing: Some(CoverTiming {
            arrival,
            required,
            relaxed,
            latest_miss,
            worst,
        }),
    };
    Ok(CoverResult {
        cover,
        cell_area,
        objective,
        stats: EngineStats {
            ties: led.ties,
            ..EngineStats::default()
        },
        notes: Vec::new(),
    })
}

impl<O: Objective<Value = f64>> State<'_, O> {
    /// Relaxes the demands that pass D cannot meet: the time each demand is held to, the number
    /// of demands whose arrival was later than their required time, and the latest such miss as
    /// (arrival, required time), `(0, 0)` without one.
    fn relax_c(
        &self,
        t: &Clock<'_>,
        demands: &[Lit],
        timed: &Timed<'_>,
    ) -> (Vec<(Lit, Fs)>, u32, (Fs, Fs)) {
        let mut relaxed = 0;
        let mut latest_miss = (0, 0);
        let mut required = Vec::with_capacity(demands.len());
        let arrival = |d: &Lit| t.arr[self.loc(d.node().raw())][usize::from(d.is_compl())];
        let missed = demands
            .iter()
            .any(|d| arrival(d) > timed.times.required(*d));
        let floor = match timed.relax {
            Relax::Worst if missed => demands.iter().map(arrival).max().unwrap_or(0),
            _ => 0,
        };
        for d in demands {
            let a = arrival(d);
            let r = timed.times.required(*d);
            if a > r {
                relaxed += 1;
                latest_miss = latest_miss.max((a, r));
            }
            required.push((*d, r.max(a).max(floor)));
        }
        (required, relaxed, latest_miss)
    }
    /// The joint move of the two phases of node `n` when one is a cell (or a wire) and the other
    /// an inverter on it: the pair {direct `q`, inverter on it for `p`} against the pair now,
    /// {direct `p`, inverter on it for `q`} (`q` is the phase that is the inverter now). The
    /// single-phase moves cannot make it: `options` gives no inverter for `p` while `q` is an
    /// inverter, and `q` alone as a cell adds a cell without freeing `p`. Both phases must be
    /// read by something other than the inverter. Every candidate of `q` is priced with the
    /// exact reference counts of the pair together (`set_imp` and `undo`, so a shared leaf or a
    /// leaf phase that is already in use costs nothing again) and the cheapest is taken when it
    /// saves more than 1e-9 um2. With a clock a state is a candidate only when `q` arrives by
    /// the earlier of its required time and that of `p` less the inverter, which also holds `p`
    /// through the inverter to its own (the checks of [`State::req_eff`]).
    fn swap_c(&self, l: &mut impl Ledger, n: usize, mut clock: Option<&mut Clock<'_>>) {
        let q = if l.imp(n, 0) == Imp::Inv {
            0
        } else if l.imp(n, 1) == Imp::Inv {
            1
        } else {
            return;
        };
        let p = 1 - q;
        // `p` is read by the inverter of `q` and by something else; `q` by something.
        if n == 0 || l.le(n, q, 0) || l.le(n, p, 1) {
            return;
        }
        // `p` must still meet what its other users ask of it, through the inverter now.
        let mut limit = None;
        if let Some(ck) = clock.as_deref() {
            let Some(inv) = self.inv_delay_c(ck, n, p) else {
                return;
            };
            limit = Some(sub(ck.req_own[n][p], inv).min(ck.req[n][q]));
        }
        let mut log = Vec::new();
        let mut best: Option<(f64, Imp)> = None;
        for opt in self.options(l, n, q) {
            if matches!(opt, Imp::Inv | Imp::Source) {
                continue;
            }
            if let (Some(ck), Some(limit)) = (clock.as_deref_mut(), limit) {
                match self.arrival_of_c(ck, n, q, opt) {
                    Some(at) if at <= limit => {}
                    _ => continue,
                }
            }
            let delta =
                self.set_imp(l, n, q, opt, &mut log) + self.set_imp(l, n, p, Imp::Inv, &mut log);
            self.undo(l, &mut log, 0);
            if delta < best.map_or(-self.obj.tie(), |prev| prev.0 - self.obj.tie()) {
                best = Some((delta, opt));
            }
        }
        let Some((_, opt)) = best else {
            return;
        };
        self.set_imp(l, n, q, opt, &mut log);
        self.set_imp(l, n, p, Imp::Inv, &mut log);
        if let Some(ck) = clock {
            ck.arr[n][q] = self.arrival_of_c(ck, n, q, opt).unwrap_or(FS_INF);
            ck.arr[n][p] = self.arrival_of_c(ck, n, p, Imp::Inv).unwrap_or(FS_INF);
        }
    }
    /// The group `gi` is decided at its later root: keep it as it is, give each used root its
    /// best alternative (priced together), or give each used root to the group. The cheapest
    /// wins; a change needs to save more than 1e-9 um2.
    ///
    /// A root is used when its group phase has uses. A root whose other phase has uses (and
    /// reads nothing of the group yet) takes the group through an inverter when the group is
    /// taken.
    ///
    /// With a clock (the exact pass under required times) a state is a candidate only when
    /// [`State::fits`] holds for it.
    fn decide_c(&self, l: &mut impl Ledger, gi: usize, mut t: Option<&mut Clock<'_>>) {
        let g = self.groups[gi];
        let roots: Vec<(usize, usize)> = g
            .roots
            .iter()
            .map(|r| (r.node as usize, usize::from(r.phase)))
            .collect();
        let used: Vec<(usize, usize)> = roots
            .iter()
            .copied()
            .filter(|&(n, p)| !l.le(n, p, 0))
            .collect();
        let latent: Vec<(usize, usize)> = roots
            .iter()
            .copied()
            .filter(|&(n, p)| l.le(n, p, 0) && !l.le(n, 1 - p, 0))
            .collect();
        if used.is_empty() && latent.is_empty() {
            return;
        }
        let leaves_ok = g.ins[..usize::from(g.len)]
            .iter()
            .all(|l| self.ok[self.loc(l.node().raw())][usize::from(l.is_compl())]);
        let mut log = Vec::new();
        let drop = self
            .price_drop(l, &used, &mut log)
            .filter(|_| self.fits_c(l, &g, t.as_deref_mut()));
        self.undo(l, &mut log, 0);
        let stale: Vec<(usize, usize, Imp)> =
            latent.iter().map(|&(n, p)| (n, p, l.imp(n, p))).collect();
        let take = leaves_ok
            .then(|| {
                let a = self.take_all(l, gi, &used, &latent, &mut log);
                let fits = self.fits_c(l, &g, t.as_deref_mut());
                self.undo(l, &mut log, 0);
                for &(n, p, old) in &stale {
                    l.put_imp(n, p, old);
                }
                fits.then_some(a)
            })
            .flatten();
        if let (Some(d), Some(t)) = (drop, take)
            && (d - t).abs() <= self.obj.tie()
        {
            l.tie();
        }
        let mut best = (0.0, 0);
        if let Some(d) = drop
            && d < best.0 - self.obj.tie()
        {
            best = (d, 1);
        }
        if let Some(t) = take
            && t < best.0 - self.obj.tie()
        {
            best = (t, 2);
        }
        match best.1 {
            1 => {
                self.price_drop(l, &used, &mut log);
            }
            2 => {
                self.take_all(l, gi, &used, &latent, &mut log);
            }
            _ => {}
        }
        if best.1 != 0
            && let Some(t) = t
        {
            for r in g.roots {
                self.refresh_c(l, t, r.node as usize);
            }
        }
    }
    /// Whether the roots of group `g` meet their required times in the current (trial) state of
    /// the cover: every used phase of both roots arrives by its effective required time, and
    /// the earlier root, whose readers the pass has visited already, is no later than it was.
    /// The arrivals are those of the leaves as they are now; `t.arr` of the two roots is left
    /// as it was. Without a clock every state fits.
    fn fits_c(&self, l: &mut impl Ledger, g: &GInfo, t: Option<&mut Clock<'_>>) -> bool {
        let Some(t) = t else {
            return true;
        };
        let nodes = [g.roots[0].node as usize, g.roots[1].node as usize];
        let early = 1 - usize::from(g.late);
        let saved = [t.arr[nodes[0]], t.arr[nodes[1]]];
        for &n in &nodes {
            self.refresh_c(l, t, n);
        }
        let mut ok = true;
        for (i, &n) in nodes.iter().enumerate() {
            for (p, &old) in saved[i].iter().enumerate() {
                if l.le(n, p, 0) {
                    continue;
                }
                let a = t.arr[n][p];
                if a == FS_INF || a > self.req_eff_c(l, t, n, p) || (i == early && a > old) {
                    ok = false;
                }
            }
        }
        t.arr[nodes[0]] = saved[0];
        t.arr[nodes[1]] = saved[1];
        ok
    }

    /// Sets the arrivals of both phases of node `n` from its implementations, the phase that is
    /// not an inverter first.
    fn refresh_c(&self, l: &mut impl Ledger, t: &mut Clock<'_>, n: usize) {
        for p in Self::phase_order_c(l, n) {
            t.arr[n][p] = self.arrival_of_c(t, n, p, l.imp(n, p)).unwrap_or(FS_INF);
        }
    }
}

// ---- times ------------------------------------------------------------------------------------

/// The times of a timed cover, by local index, next to the [`State`].
struct Clock<'a> {
    model: &'a dyn MatchDelay,
    /// The master pin of each input slot of each entry of `State::cells`.
    pins: Vec<[u16; 6]>,
    inv_pin: u16,
    /// The load of each phase of each node in fF (the structural load of the node, or the
    /// estimate of an earlier cover), and the delay the wire of the node adds.
    load: Vec<[f64; 2]>,
    wire_d: Vec<Fs>,
    /// The arrival at each source node.
    src: Vec<Fs>,
    arr: Vec<[Fs; 2]>,
    req: Vec<[Fs; 2]>,
    /// The required time of each phase from its users other than an inverter on it: `req`
    /// without the part that comes through the inverter of the other phase.
    req_own: Vec<[Fs; 2]>,
    /// The pins of each group of `State::groups`.
    gt: Vec<GroupPins>,
}

/// The pins of a group's cell: the master pin of each input slot, the master pin of the output
/// of each root, and whether the function of that output depends on that input.
struct GroupPins {
    ins: [u16; 6],
    outs: [u16; 2],
    dep: [[bool; 6]; 2],
}

/// Whether the table `bits` of `k` variables depends on variable `i`.
fn depends(bits: u64, k: usize, i: usize) -> bool {
    (0..1usize << k)
        .filter(|r| r >> i & 1 == 0)
        .any(|r| bits >> r & 1 != bits >> (r | 1 << i) & 1)
}

impl<'a> Clock<'a> {
    fn new(
        st: &State<'_, impl Objective<Value = f64>>,
        ir: &BitIr,
        lib: &MatchLib,
        demands: &[Lit],
        timed: &Timed<'a>,
    ) -> Clock<'a> {
        let sorted = |cell: LibCellId| {
            let mut out = [0u16; 6];
            if let Some(p) = lib.var_pins(cell) {
                let mut p = p.to_vec();
                p.sort_unstable();
                for (o, x) in out.iter_mut().zip(p) {
                    *o = x;
                }
            }
            out
        };
        let pins = st.cd.cells().iter().map(|&c| sorted(c)).collect();
        let inv_pin = sorted(st.inv_cell)[0];
        let c_ref = timed.model.c_ref_ff();
        let n = st.ids.len();
        let mut logic = vec![0u32; n];
        for &x in &st.order {
            for f in ir.fanins(st.node(x as usize)) {
                logic[st.loc(f.node().raw())] += 1;
            }
        }
        let sinks = sinks_of(&logic, demands, timed.sink_caps, c_ref, |raw| {
            Some(st.loc(raw))
        });
        let mut load = Vec::with_capacity(n);
        let mut wire_d = Vec::with_capacity(n);
        for (x, s) in sinks.into_iter().enumerate() {
            let (l, d) = node_load(s, c_ref, timed.wire);
            // A node the buffered-net model selects keeps its structural load: that load is
            // the driver of a buffered net, not its pins plus a wire.
            let est = timed
                .loads
                .filter(|_| timed.wire.buffered().is_none())
                .and_then(|e| e.of(st.node(x).raw()));
            // The wire capacitance of the structural shape: the structural load less the
            // capacitance of its pins.
            let wire_cap = l - sink_pins(s, c_ref).1;
            load.push(match est {
                Some(e) => e.map(|c| if c > 0.0 { c + wire_cap } else { l }),
                None => [l, l],
            });
            wire_d.push(d);
        }
        let src = (0..n)
            .map(|x| {
                let node = st.node(x);
                let a = [false, true]
                    .into_iter()
                    .filter_map(|c| timed.times.arrival(Lit::new(node, c)))
                    .max();
                if x == 0 { 0 } else { a.unwrap_or(0) }
            })
            .collect();
        let gt = st
            .groups
            .iter()
            .map(|g| {
                let mut out = GroupPins {
                    ins: [0; 6],
                    outs: [0; 2],
                    dep: [[false; 6]; 2],
                };
                if let Some(c) = lib.multi_cells().iter().find(|c| c.cell == g.cell) {
                    for (o, x) in out.ins.iter_mut().zip(&c.inputs) {
                        *o = *x;
                    }
                    for (i, r) in g.roots.iter().enumerate() {
                        let Some(o) = c.outputs.get(usize::from(r.pos)) else {
                            continue;
                        };
                        out.outs[i] = o.pin;
                        for s in 0..usize::from(g.len).min(c.inputs.len()) {
                            out.dep[i][s] = depends(o.bits, c.inputs.len(), s);
                        }
                    }
                }
                out
            })
            .collect();
        Clock {
            model: timed.model,
            gt,
            pins,
            inv_pin,
            load,
            wire_d,
            src,
            arr: vec![[FS_INF; 2]; n],
            req: vec![[FS_INF; 2]; n],
            req_own: vec![[FS_INF; 2]; n],
        }
    }
}

/// A best implementation of a phase found so far: area flow, arrival, the implementation.
type Best = (f64, Fs, Imp);

impl Clock<'_> {
    /// The delay of the fanout and the wire of node `n` driven by `cell`.
    fn fo(&self, n: usize, p: usize, cell: LibCellId) -> Fs {
        add(
            self.model.fanout_delay(self.load[n][p], cell),
            self.wire_d[n],
        )
    }
}

#[allow(
    clippy::many_single_char_names,
    reason = "n is a node, p a phase, t the clock, r a required and a an arrival time throughout"
)]
impl<O: Objective<Value = f64>> State<'_, O> {
    /// The delay through the inverter that drives phase `p` of node `n`, fanout included.
    fn inv_delay_c(&self, t: &Clock<'_>, n: usize, p: usize) -> Option<Fs> {
        let d = t.model.pin_delay(self.inv_cell, t.inv_pin, t.load[n][p])?;
        Some(add(d, t.fo(n, p, self.inv_cell)))
    }

    /// The arrival of phase `p` of node `n` implemented by `imp`, from the arrivals of what it
    /// reads; `None` when it reads a phase without an implementation or the model has no delay
    /// for one of its arcs.
    fn arrival_of_c(&self, t: &Clock<'_>, n: usize, p: usize, imp: Imp) -> Option<Fs> {
        match imp {
            Imp::None => None,
            Imp::Group(g) => {
                let info = &self.groups[g as usize];
                let ri = info.roots.iter().position(|r| r.node as usize == n)?;
                if usize::from(info.roots[ri].phase) != p {
                    return None;
                }
                let gt = &t.gt[g as usize];
                let mut a = Fs::MIN;
                let mut any = false;
                for (slot, l) in info.ins[..usize::from(info.len)].iter().enumerate() {
                    let x = self.loc(l.node().raw());
                    let q = usize::from(l.is_compl());
                    if !self.ok[x][q] {
                        return None;
                    }
                    if !gt.dep[ri][slot] {
                        continue;
                    }
                    let d =
                        t.model
                            .arc_delay(info.cell, gt.ins[slot], gt.outs[ri], t.load[n][p])?;
                    a = a.max(add(t.arr[x][q], d));
                    any = true;
                }
                any.then(|| add(a, t.fo(n, p, info.cell)))
            }
            Imp::Source => (p == 0).then(|| t.src[n]),
            Imp::Inv => {
                if !self.ok[n][1 - p] {
                    return None;
                }
                Some(add(t.arr[n][1 - p], self.inv_delay_c(t, n, p)?))
            }
            Imp::Cand(i) => {
                let pk = self.cd.packed(n, i as usize);
                let c = self.cand(n, i as usize);
                match c.kind {
                    Kind::Alias { leaf, flip } => {
                        let x = self.loc(leaf);
                        let q = p ^ usize::from(flip);
                        self.ok[x][q].then(|| t.arr[x][q])
                    }
                    Kind::Gate { cell, out_neg } => {
                        if usize::from(out_neg) != p {
                            return None;
                        }
                        let mut a = Fs::MIN;
                        for (slot, l) in c.inputs().iter().enumerate() {
                            let x = self.loc(l.node().raw());
                            let q = usize::from(l.is_compl());
                            if !self.ok[x][q] {
                                return None;
                            }
                            let pin = t.pins[pk.cell as usize][slot];
                            let d = t.model.pin_delay(cell, pin, t.load[n][p])?;
                            a = a.max(add(t.arr[x][q], d));
                        }
                        Some(add(a, t.fo(n, p, cell)))
                    }
                }
            }
        }
    }

    /// The required time phase `p` of node `n` must meet now: its own, and when the other
    /// phase is a used inverter on it, that phase's required time less the inverter.
    fn req_eff_c(&self, l: &mut impl Ledger, t: &Clock<'_>, n: usize, p: usize) -> Fs {
        let mut r = t.req[n][p];
        if l.imp(n, 1 - p) == Imp::Inv && !l.le(n, 1 - p, 0) {
            let d = self.inv_delay_c(t, n, 1 - p).unwrap_or(0);
            r = r.min(sub(t.req[n][1 - p], d));
        }
        r
    }

    /// Chooses the implementation of each phase of `n` among the best direct ones and the
    /// other phase plus an inverter; sets `af`, `ok`, `imp` and the arrival. By arrival then
    /// area flow when `by_arrival`, else by area flow among those that meet the required time.
    fn settle_timed_c(
        &mut self,
        led: &mut Global,
        t: &mut Clock<'_>,
        n: usize,
        direct: [Best; 2],
        by_arrival: bool,
    ) {
        let inv = [self.inv_delay_c(t, n, 0), self.inv_delay_c(t, n, 1)];
        let mut pick: [Best; 2] = [(INF, FS_INF, Imp::None); 2];
        for p in 0..2 {
            let o = direct[1 - p];
            let alt = match inv[p] {
                Some(d) if o.0.is_finite() && n != 0 => {
                    let a = add(o.1, d);
                    (by_arrival || a <= t.req[n][p]).then_some((
                        o.0 + self.inv_price(n, p),
                        a,
                        Imp::Inv,
                    ))
                }
                _ => None,
            };
            let dp = direct[p];
            pick[p] = match alt {
                None => dp,
                Some(alt) if !dp.0.is_finite() => alt,
                Some(alt) => {
                    let keep = if by_arrival {
                        (dp.1, dp.0) <= (alt.1, alt.0)
                    } else {
                        dp.0 <= alt.0
                    };
                    if keep { dp } else { alt }
                }
            };
        }
        // Each inverter reads the direct implementation of the other phase; never both.
        if pick[0].2 == Imp::Inv && pick[1].2 == Imp::Inv {
            let q = usize::from(direct[1].0 < direct[0].0);
            pick[q] = direct[q];
        }
        for (p, best) in pick.iter().enumerate() {
            self.af[n][p] = best.0;
            led.imp[n][p] = best.2;
            self.ok[n][p] = best.0.is_finite();
        }
        for p in Self::phase_order_c(led, n) {
            t.arr[n][p] = self.arrival_of_c(t, n, p, led.imp[n][p]).unwrap_or(FS_INF);
        }
    }

    /// The phases of `n`, the one that is not an inverter first.
    fn phase_order_c(l: &mut impl Ledger, n: usize) -> [usize; 2] {
        if l.imp(n, 0) == Imp::Inv {
            [1, 0]
        } else {
            [0, 1]
        }
    }

    /// The area-flow pass with times: pass D when `by_arrival`, else the area-flow pass under
    /// the required times of `t`.
    fn flow_timed_c(&mut self, led: &mut Global, t: &mut Clock<'_>, by_arrival: bool) {
        self.settle(led, 0, [(0.0, Imp::Source), (0.0, Imp::Source)]);
        t.arr[0] = [0, 0];
        for n in 1..self.ids.len() {
            if !self.is_logic(n) {
                self.settle_timed_c(
                    led,
                    t,
                    n,
                    [(0.0, t.src[n], Imp::Source), (INF, FS_INF, Imp::None)],
                    true,
                );
            }
        }
        for oi in 0..self.order.len() {
            let n = self.order[oi] as usize;
            let mut direct: [Best; 2] = [(INF, FS_INF, Imp::None); 2];
            for ci in 0..self.count(n) {
                let c = self.cand(n, ci);
                let spread = |lits: &mut dyn Iterator<Item = (Lit, usize)>| -> Option<f64> {
                    let mut s = 0.0;
                    for (l, ph) in lits {
                        let x = self.loc(l.node().raw());
                        if !self.ok[x][ph] {
                            return None;
                        }
                        s += self.obj.share(self.af[x][ph], self.uses[x]);
                    }
                    Some(s)
                };
                let phases: Vec<(usize, f64)> = match c.kind {
                    Kind::Gate { cell, out_neg } => {
                        let mut it = c.inputs().iter().map(|l| (*l, usize::from(l.is_compl())));
                        spread(&mut it)
                            .map(|s| {
                                let at = self.site(n, out_neg.into(), c.inputs());
                                (usize::from(out_neg), self.obj.own_cell(cell, at) + s)
                            })
                            .into_iter()
                            .collect()
                    }
                    Kind::Alias { leaf, flip } => (0..2)
                        .filter_map(|p| {
                            let lp = p ^ usize::from(flip);
                            let mut it = std::iter::once((Lit::new(NodeId::new(leaf), false), lp));
                            spread(&mut it).map(|s| (p, s))
                        })
                        .collect(),
                };
                for (p, cost) in phases {
                    let imp = Imp::Cand(ci as u32);
                    let Some(a) = self.arrival_of_c(t, n, p, imp) else {
                        continue;
                    };
                    let better = if by_arrival {
                        (a, cost) < (direct[p].1, direct[p].0)
                    } else {
                        a <= t.req[n][p] && cost < direct[p].0
                    };
                    if better {
                        direct[p] = (cost, a, imp);
                    }
                }
            }
            if let Some((gi, p, cost)) = self.group_flow(n) {
                let imp = Imp::Group(gi);
                if let Some(a) = self.arrival_of_c(t, n, p, imp) {
                    let better = if by_arrival {
                        (a, cost) < (direct[p].1, direct[p].0)
                    } else {
                        a <= t.req[n][p] && cost < direct[p].0
                    };
                    if better {
                        direct[p] = (cost, a, imp);
                    }
                }
            }
            self.settle_timed_c(led, t, n, direct, by_arrival);
        }
    }

    /// The exact pass under required times: as [`State::exact`], each used phase choosing only
    /// among the implementations whose arrival meets its required time. Arrivals are kept
    /// current in visit order.
    fn exact_timed_c(&mut self, led: &mut Global, t: &mut Clock<'_>) {
        for oi in 0..self.order.len() {
            let n = self.order[oi] as usize;
            // The leaves of `n` may have moved earlier in this pass: both phases from them first,
            // so an inverter option reads the arrival of the other phase as it is now.
            for p in Self::phase_order_c(led, n) {
                t.arr[n][p] = self.arrival_of_c(t, n, p, led.imp[n][p]).unwrap_or(FS_INF);
            }
            let (held, decide) = self.group_role(led, n);
            for p in Self::phase_order_c(led, n) {
                if led.refs[n][p] == 0 || held == Some(p) {
                    t.arr[n][p] = self.arrival_of_c(t, n, p, led.imp[n][p]).unwrap_or(FS_INF);
                    continue;
                }
                let r = self.req_eff_c(led, t, n, p);
                let cur = led.imp[n][p];
                let mut best = (self.release(led, n, p, cur), cur);
                for opt in self.options(led, n, p) {
                    if opt == cur {
                        continue;
                    }
                    match self.arrival_of_c(t, n, p, opt) {
                        Some(a) if a <= r => {}
                        _ => continue,
                    }
                    let a = self.trial(led, n, p, opt);
                    if a < best.0 - self.obj.tie() {
                        best = (a, opt);
                    }
                }
                led.imp[n][p] = best.1;
                for &(cn, cp) in self.children(n, p, best.1).as_slice() {
                    self.bump(led, cn, cp, true);
                }
                t.arr[n][p] = self.arrival_of_c(t, n, p, best.1).unwrap_or(FS_INF);
            }
            if let Some(gi) = decide {
                self.decide_c(led, gi, Some(&mut *t));
                self.refresh_c(led, t, n);
            }
            if self.group_at[n] == NO_GROUP {
                self.swap_c(led, n, Some(&mut *t));
            }
            for p in 0..2 {
                if led.imp[n][p] == Imp::Inv {
                    t.arr[n][p] = self.arrival_of_c(t, n, p, Imp::Inv).unwrap_or(FS_INF);
                }
            }
        }
    }

    /// The required times of the used phases: `required` at the demands, then backwards over
    /// the chosen cover in reverse visit order, `req(leaf) = min over users of (req(user) -
    /// delay)`, the inverter phase of a node before the phase it reads.
    fn backward_c(&mut self, led: &mut Global, t: &mut Clock<'_>, required: &[(Lit, Fs)]) {
        t.req.iter_mut().for_each(|r| *r = [FS_INF; 2]);
        t.req_own.iter_mut().for_each(|r| *r = [FS_INF; 2]);
        for (d, r) in required {
            let x = self.loc(d.node().raw());
            let p = usize::from(d.is_compl());
            t.req[x][p] = t.req[x][p].min(*r);
            t.req_own[x][p] = t.req_own[x][p].min(*r);
        }
        let nodes: Vec<usize> = (0..self.ids.len()).filter(|&n| !self.is_logic(n)).collect();
        let order: Vec<usize> = self.order.iter().rev().map(|&n| n as usize).collect();
        for n in order.into_iter().chain(nodes) {
            let [a, b] = Self::phase_order_c(led, n);
            for p in [b, a] {
                let r = t.req[n][p];
                if led.refs[n][p] == 0 || r == FS_INF {
                    continue;
                }
                match led.imp[n][p] {
                    Imp::None | Imp::Source => {}
                    Imp::Group(g) => {
                        let info = self.groups[g as usize];
                        let Some(ri) = info.roots.iter().position(|r| r.node as usize == n) else {
                            continue;
                        };
                        let r = sub(r, t.fo(n, p, info.cell));
                        for (slot, l) in info.ins[..usize::from(info.len)].iter().enumerate() {
                            if !t.gt[g as usize].dep[ri][slot] {
                                continue;
                            }
                            let x = self.loc(l.node().raw());
                            let q = usize::from(l.is_compl());
                            let (pin, out) =
                                (t.gt[g as usize].ins[slot], t.gt[g as usize].outs[ri]);
                            let d = t
                                .model
                                .arc_delay(info.cell, pin, out, t.load[n][p])
                                .unwrap_or(0);
                            t.req[x][q] = t.req[x][q].min(sub(r, d));
                            t.req_own[x][q] = t.req_own[x][q].min(sub(r, d));
                        }
                    }
                    Imp::Inv => {
                        let d = self.inv_delay_c(t, n, p).unwrap_or(0);
                        t.req[n][1 - p] = t.req[n][1 - p].min(sub(r, d));
                    }
                    Imp::Cand(i) => {
                        let pk = self.cd.packed(n, i as usize);
                        let c = self.cand(n, i as usize);
                        match c.kind {
                            Kind::Alias { leaf, flip } => {
                                let x = self.loc(leaf);
                                let q = p ^ usize::from(flip);
                                t.req[x][q] = t.req[x][q].min(r);
                                t.req_own[x][q] = t.req_own[x][q].min(r);
                            }
                            Kind::Gate { cell, .. } => {
                                let r = sub(r, t.fo(n, p, cell));
                                for (slot, l) in c.inputs().iter().enumerate() {
                                    let x = self.loc(l.node().raw());
                                    let q = usize::from(l.is_compl());
                                    let pin = t.pins[pk.cell as usize][slot];
                                    let d = t.model.pin_delay(cell, pin, t.load[n][p]).unwrap_or(0);
                                    t.req[x][q] = t.req[x][q].min(sub(r, d));
                                    t.req_own[x][q] = t.req_own[x][q].min(sub(r, d));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// The arrivals of every node and phase from the chosen implementations, from scratch in
    /// visit order.
    fn forward_c(&self, led: &mut Global, t: &mut Clock<'_>) {
        t.arr[0] = [0, 0];
        let sources: Vec<usize> = (1..self.ids.len()).filter(|&n| !self.is_logic(n)).collect();
        let logic: Vec<usize> = self.order.iter().map(|&n| n as usize).collect();
        for n in sources.into_iter().chain(logic) {
            for p in Self::phase_order_c(led, n) {
                t.arr[n][p] = self.arrival_of_c(t, n, p, led.imp[n][p]).unwrap_or(FS_INF);
            }
        }
    }

    /// The latest arrival of a demand.
    fn worst_c(&self, t: &Clock<'_>, demands: &[Lit]) -> Fs {
        demands
            .iter()
            .map(|d| t.arr[self.loc(d.node().raw())][usize::from(d.is_compl())])
            .max()
            .unwrap_or(0)
    }

    /// `SYN0413` for demand `d`, which the area cover implements and the delay cover cannot:
    /// the cells the model gives no delay for, by name.
    fn no_delay_c(&self, ir: &BitIr, m: BModuleId, t: &Clock<'_>, d: Lit) -> Diagnostic {
        let mut cells: Vec<LibCellId> = self
            .cd
            .cells()
            .iter()
            .enumerate()
            .filter(|(e, c)| {
                (0..6).any(|slot| {
                    let pin = t.pins[*e][slot];
                    slot < usize::from(self.cell_inputs_c(*e))
                        && t.model.pin_delay(**c, pin, 0.0).is_none()
                })
            })
            .map(|(_, c)| *c)
            .collect();
        if t.model.pin_delay(self.inv_cell, t.inv_pin, 0.0).is_none() {
            cells.push(self.inv_cell);
        }
        cells.sort_unstable();
        cells.dedup();
        let module = ir.module_name(m);
        let ids: Vec<u32> = cells.iter().map(|c| c.raw()).collect();
        Diagnostic::new(
            SYN0413,
            format!(
                "module `{module}`: the delay cover cannot implement literal {}: the delay model has no delay for an arc of {} of the cells that would",
                d.raw(),
                cells.len()
            ),
        )
        .with_payload(serde_json::json!({ "module": module, "literal": d.raw(), "cells": ids }))
    }

    /// The input count of the cell of entry `e` of `State::cells`: the inputs of a candidate
    /// that names it.
    fn cell_inputs_c(&self, e: usize) -> u8 {
        self.cd
            .all()
            .find(|p| p.flags & Packed::WIRE == 0 && p.cell as usize == e)
            .map_or(0, |p| p.flags & 0b111)
    }

    /// `SYN0411` for the first demand whose arrival exceeds the time it is held to.
    fn check_c(
        &self,
        ir: &BitIr,
        m: BModuleId,
        t: &Clock<'_>,
        required: &[(Lit, Fs)],
        pass: &str,
    ) -> Result<(), Diagnostic> {
        for (d, r) in required {
            let a = t.arr[self.loc(d.node().raw())][usize::from(d.is_compl())];
            if a > *r {
                let module = ir.module_name(m);
                return Err(Diagnostic::new(
                    SYN0411,
                    format!(
                        "module `{module}`: after {pass} the literal {} arrives at {a} fs, later than its required time {r} fs",
                        d.raw()
                    ),
                )
                .with_payload(serde_json::json!({
                    "module": module, "literal": d.raw(), "arrival_fs": a, "required_fs": r, "pass": pass,
                })));
            }
        }
        Ok(())
    }
}
