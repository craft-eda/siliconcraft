//! The rankings of cuts: a unit price, a cost model (area flow) and arrival first.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::expect_used,
    reason = "a cut has at most six leaves, a module has fewer than MAX_NODES nodes, and a, b, i, j, k are cuts, cursors and the leaf limit of a merge, and every node a lookup asks for is in the sorted ID list that was built from the same module"
)]

use std::collections::BTreeMap;
use std::sync::RwLock;

use craft_bit::{Lit, NodeId};
use craft_core::id::LibCellId;

use super::Ranking;
use super::store::Cut;
use crate::map::cost::CostModel;
use crate::map::delay::{FS_INF, Fs, MatchDelay, ModuleTimes, add, node_load, sinks_of};
use crate::map::engine::body::Body;
use crate::matchlib::MatchLib;
use crate::timing::WireModel;

/// How the cuts of a node are ranked and which are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CutRank {
    /// By area flow, then leaf count, then leaf IDs.
    Area,
    /// By arrival, then area flow, leaf count and leaf IDs (Mishchenko et al., ICCAD 2007).
    /// With `area_slot`, the best cut by area flow is always kept, in place of the worst kept
    /// cut.
    Arrival {
        /// Keep the best cut by area flow.
        area_slot: bool,
    },
}

/// What [`enumerate_timed`](super::enumerate_timed) reads to rank cuts by arrival.
#[derive(Clone, Copy)]
pub struct CutTimes<'a> {
    /// The delay of a match.
    pub model: &'a dyn MatchDelay,
    /// The wire model of the structural load.
    pub wire: &'a dyn WireModel,
    /// The arrivals at the inputs of the module.
    pub times: &'a ModuleTimes,
    /// The literals the cover will be asked for: with the fanins of the logic nodes they are
    /// the sinks of the structural load, as in the cover.
    pub demands: &'a [Lit],
    /// The capacitance in fF of the sink of each demand, by position, as
    /// [`DelayInputs::sink_caps`](crate::map::DelayInputs::sink_caps).
    pub sink_caps: Option<&'a [f64]>,
    /// The ranking ([`CutRank::Area`] gives the cuts of [`enumerate_priced_nodes`](super::enumerate_priced_nodes)).
    pub rank: CutRank,
}

/// The arrival `a` as a cut stores it: saturating at the `i32` bounds, [`FS_INF`] at the top.
fn stored(a: Fs) -> i32 {
    i32::try_from(a.clamp(Fs::from(i32::MIN), Fs::from(i32::MAX))).unwrap_or(i32::MAX)
}

/// Every cut costs one unit, as for a LUT mapper.
pub(in crate::map) struct Unit;

impl Ranking for Unit {
    type Scratch = ();
    type Aux = ();
    const BY_ARRIVAL: bool = false;

    fn scratch(&self) {}
    fn source(&self, _: usize, _: u32) {}
    fn area(&self, (): &mut (), _tt: u64, _k: usize) -> f64 {
        1.0
    }
    fn share(&self, flow: f64, uses: f64) -> f64 {
        flow / uses
    }
    fn arrival<A: Fn(NodeId) -> usize>(
        &self,
        (): &mut (),
        _: usize,
        _: &Cut,
        _: &[()],
        _: &A,
    ) -> i32 {
        0
    }
    fn settle(&self, (): &mut (), _: usize, _: Option<&Cut>) {}
}

/// The answers of a cost model to [`CostModel::cut`], cached by `(k, tt)`: the memo of one chunk.
type PriceMemo = BTreeMap<(u8, u64), f64>;

/// The value of `key`: from the memo of the chunk, else from the memo that all chunks share, else
/// made by `make` and put in both. The value is a pure function of the key, so what the chunks
/// find in the shared memo, and in what order, does not change a result; the canonical form of a
/// function of six inputs costs far more than a lookup.
fn memoised<V: Copy>(
    local: &mut BTreeMap<(u8, u64), V>,
    shared: &RwLock<BTreeMap<(u8, u64), V>>,
    key: (u8, u64),
    make: impl FnOnce() -> V,
) -> V {
    if let Some(&v) = local.get(&key) {
        return v;
    }
    let found = shared.read().ok().and_then(|m| m.get(&key).copied());
    let v = found.unwrap_or_else(|| {
        let v = make();
        if let Ok(mut w) = shared.write() {
            w.insert(key, v);
        }
        v
    });
    local.insert(key, v);
    v
}

/// Cuts priced by a cost model: the area flow.
pub(super) struct Priced<'a, C: CostModel + ?Sized> {
    cost: &'a C,
    /// The prices found so far by any chunk.
    shared: RwLock<PriceMemo>,
}

impl<'a, C: CostModel + ?Sized> Priced<'a, C> {
    pub(super) fn new(cost: &'a C) -> Priced<'a, C> {
        Priced {
            cost,
            shared: RwLock::new(PriceMemo::new()),
        }
    }

    fn price(&self, memo: &mut PriceMemo, tt: u64, k: usize) -> f64 {
        let k = k as u8;
        memoised(memo, &self.shared, (k, tt), || self.cost.cut(tt, k))
    }
}

impl<C: CostModel + ?Sized> Ranking for Priced<'_, C> {
    type Scratch = PriceMemo;
    type Aux = ();
    const BY_ARRIVAL: bool = false;

    fn scratch(&self) -> PriceMemo {
        PriceMemo::new()
    }
    fn source(&self, _: usize, _: u32) {}
    fn area(&self, memo: &mut PriceMemo, tt: u64, k: usize) -> f64 {
        self.price(memo, tt, k)
    }
    fn share(&self, flow: f64, uses: f64) -> f64 {
        self.cost.share(flow, uses)
    }
    fn arrival<A: Fn(NodeId) -> usize>(
        &self,
        _: &mut PriceMemo,
        _: usize,
        _: &Cut,
        _: &[()],
        _: &A,
    ) -> i32 {
        0
    }
    fn settle(&self, _: &mut PriceMemo, _: usize, _: Option<&Cut>) {}
}

/// The cell that the arrival ranking prices a function by: the cell, its slowest pin and
/// whether an inverter is needed.
type CellPick = (LibCellId, u16, bool);

/// Per truth table: the cell, its slowest pin and whether an inverter is needed; `None` for a
/// function without a cell that has a delay. Memo of one chunk.
type CellMemo = BTreeMap<(u8, u64), Option<CellPick>>;

/// The tables of the arrival ranking, read-only during one enumeration.
pub(super) struct Arrivals<'a> {
    lib: &'a MatchLib,
    t: CutTimes<'a>,
    area_slot: bool,
    /// The inverter and its pin.
    inv: (LibCellId, u16),
    /// By local index: the load of the node in fF and the delay of its wire.
    load: Vec<f64>,
    wire_d: Vec<Fs>,
    /// By local index: the arrival of a source.
    source: Vec<Fs>,
    /// The cells found so far by any chunk.
    shared: RwLock<CellMemo>,
}

impl<'a> Arrivals<'a> {
    /// The tables for the nodes of `body`: the loads from the logic fanins and the demands, and
    /// the source arrival of every node.
    pub(super) fn new(
        lib: &'a MatchLib,
        t: &CutTimes<'a>,
        area_slot: bool,
        body: &Body<'_>,
    ) -> Arrivals<'a> {
        let (inv, _) = lib.inverter();
        let pin = lib
            .var_pins(inv)
            .and_then(|p| p.iter().copied().min())
            .unwrap_or(0);
        let ids = &body.ids;
        let logic: Vec<u32> = craft_kernel::map_range(ids.len(), |i| body.logic_uses(i));
        let c_ref = t.model.c_ref_ff();
        let sinks = sinks_of(&logic, t.demands, t.sink_caps, c_ref, |raw| {
            ids.binary_search(&raw).ok()
        });
        let (mut load, mut wire_d) = (Vec::new(), Vec::new());
        for s in sinks {
            let (l, d) = node_load(s, c_ref, t.wire);
            load.push(l);
            wire_d.push(d);
        }
        let times = t.times;
        let source = ids
            .iter()
            .map(|&raw| {
                if raw == 0 {
                    return 0;
                }
                let n = NodeId::new(raw);
                [false, true]
                    .into_iter()
                    .filter_map(|c| times.arrival(Lit::new(n, c)))
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        Arrivals {
            lib,
            t: *t,
            area_slot,
            inv: (inv, pin),
            load,
            wire_d,
            source,
            shared: RwLock::new(CellMemo::new()),
        }
    }

    /// The cell of the function `tt` of `k` leaves, its slowest pin and whether an inverter
    /// is needed.
    fn cell(&self, memo: &mut CellMemo, tt: u64, k: u8) -> Option<CellPick> {
        let (lib, model) = (self.lib, self.t.model);
        memoised(memo, &self.shared, (k, tt), || {
            let ms = lib.matches(tt, k);
            let cell = ms.first()?.cell;
            let plain = ms
                .iter()
                .any(|x| x.cell == cell && x.in_neg == 0 && !x.out_neg);
            let mut slow: Option<(Fs, u16)> = None;
            for &p in lib.var_pins(cell)? {
                let d = model.pin_delay(cell, p, 0.0)?;
                if slow.is_none_or(|(s, _)| d > s) {
                    slow = Some((d, p));
                }
            }
            slow.map(|(_, p)| (cell, p, !plain))
        })
    }

    /// The arrival of cut `c` of the node at local index `ni`; `at` gives the local index of a
    /// leaf and `arr` the arrivals made so far.
    fn of_cut<A: Fn(NodeId) -> usize>(
        &self,
        memo: &mut CellMemo,
        c: &Cut,
        ni: usize,
        arr: &[Fs],
        at: &A,
    ) -> Fs {
        let Some((cell, pin, inv)) = self.cell(memo, c.tt, c.len) else {
            return FS_INF;
        };
        let load = self.load[ni];
        let Some(mut d) = self.t.model.pin_delay(cell, pin, load) else {
            return FS_INF;
        };
        if inv {
            match self.t.model.pin_delay(self.inv.0, self.inv.1, load) {
                Some(x) => d = add(d, x),
                None => return FS_INF,
            }
        }
        let leaves = c.leaves().iter().map(|l| arr[at(*l)]).max().unwrap_or(0);
        add(leaves, d)
    }

    /// The arrival of the node at local index `ni` from its best cut.
    fn settle(&self, memo: &mut CellMemo, ni: usize, best: Option<&Cut>) -> Fs {
        match best {
            Some(c) if c.arr != i32::MAX => {
                let fo = self.cell(memo, c.tt, c.len).map_or(0, |(cell, _, _)| {
                    self.t.model.fanout_delay(self.load[ni], cell)
                });
                add(add(Fs::from(c.arr), fo), self.wire_d[ni])
            }
            _ => FS_INF,
        }
    }
}

/// Cuts ranked by arrival first, then by the area flow of a cost model.
pub(super) struct Timed<'a, C: CostModel + ?Sized> {
    pub(super) price: Priced<'a, C>,
    pub(super) clock: Arrivals<'a>,
}

impl<C: CostModel + ?Sized> Ranking for Timed<'_, C> {
    type Scratch = (PriceMemo, CellMemo);
    type Aux = Fs;
    const BY_ARRIVAL: bool = true;

    fn scratch(&self) -> Self::Scratch {
        (PriceMemo::new(), CellMemo::new())
    }
    fn source(&self, local: usize, _: u32) -> Fs {
        self.clock.source[local]
    }
    fn area(&self, s: &mut Self::Scratch, tt: u64, k: usize) -> f64 {
        self.price.price(&mut s.0, tt, k)
    }
    fn share(&self, flow: f64, uses: f64) -> f64 {
        self.price.cost.share(flow, uses)
    }
    fn arrival<A: Fn(NodeId) -> usize>(
        &self,
        s: &mut Self::Scratch,
        ni: usize,
        c: &Cut,
        aux: &[Fs],
        at: &A,
    ) -> i32 {
        stored(self.clock.of_cut(&mut s.1, c, ni, aux, at))
    }
    fn settle(&self, s: &mut Self::Scratch, ni: usize, best: Option<&Cut>) -> Fs {
        self.clock.settle(&mut s.1, ni, best)
    }
    fn area_slot(&self) -> bool {
        self.clock.area_slot
    }
}
