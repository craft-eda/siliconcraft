//! The price of an implementation in the area-flow cover and in the cut ranking.
//!
//! A [`CostModel`] gives the own cost of a cell, an inverter and a group, how a flow is divided
//! among its uses, the price of a cut and the tolerance under which two prices tie. The cover
//! engine ([`AreaFlowEngine`](super::engine::AreaFlowEngine)) asks it for every number it
//! compares. A price is fixed for a whole pass: it is a function of the [`Site`] only and never
//! of the reference counts, so `acquire`, `release` and `undo` of the cover stay exact inverses.

use std::collections::BTreeMap;

use sc_bit::Lit;
use sc_core::id::LibCellId;

use crate::matchlib::MatchLib;

/// Where a price is asked: the node and its phase, the leaves of the candidate and the fixed
/// estimate of the uses of the node.
#[derive(Clone, Copy, Debug)]
pub struct Site<'a> {
    /// The raw ID of the node.
    pub node: u32,
    /// The phase the implementation gives (0 the node, 1 its complement).
    pub phase: u8,
    /// The literals the implementation reads: the leaves of a cell in master pin order, the
    /// other phase of the node for an inverter.
    pub leaves: &'a [Lit],
    /// The estimated number of uses of the node (the fanins of the logic nodes and the
    /// demands, at least one), fixed before the first pass.
    pub est_uses: f64,
}

/// The price of one implementation, for engines that minimise a scalar (area flow, exact area,
/// area recovery under required times). Every method is a pure function of its arguments.
pub trait CostModel: Send + Sync {
    /// The own cost of a cell placed for the phase of a node (its Liberty area).
    fn cell(&self, cell: LibCellId, at: Site<'_>) -> f64;
    /// The own cost of the inverter of a phase (the area of the smallest inverter).
    fn inverter(&self, at: Site<'_>) -> f64;
    /// The own cost of the complement of a flop's stored value from the second output of the
    /// flop's twin cell (`extra_um2` more area than the flop). It takes the place of the
    /// inverter of the phase.
    fn flop_complement(&self, extra_um2: f64, at: Site<'_>) -> f64;
    /// The own cost of a cell with several outputs (its area).
    fn group(&self, cell: LibCellId, at: Site<'_>) -> f64;
    /// The flow of a group divided among its roots: `total` is the group's cost and flow of its
    /// leaves, `mine` the estimated uses of this root and `all` those of both roots.
    fn group_share(&self, total: f64, mine: f64, all: f64) -> f64;
    /// The flow of a leaf divided among its uses.
    fn share(&self, flow: f64, uses: f64) -> f64;
    /// The cut-ranking price of the function `tt` of `k` leaves.
    fn cut(&self, tt: u64, k: u8) -> f64;
    /// The tolerance in the unit of the prices under which two prices tie.
    fn tie(&self) -> f64;
}

/// The values of the knob `map.cost_model`. [`CostKind::mapper`] (in `engine.rs`) gives the
/// engine and the model of a kind together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CostKind {
    /// [`MinArea`]: the Liberty area of each cell.
    #[default]
    Area,
}

impl CostKind {
    /// The kind a knob value names.
    #[must_use]
    pub fn parse(name: &str) -> Option<CostKind> {
        match name {
            "area" => Some(CostKind::Area),
            _ => None,
        }
    }
}

/// The tie tolerance of [`MinArea`] in um2.
pub const AREA_TIE: f64 = 1e-9;

/// The cell area. A leaf's flow is shared evenly among its uses, a group's flow among its roots
/// in proportion to their uses, a cut costs the smallest matching cell (a function without a
/// cell costs `k - 1` of the larger two-input gate, at least one), and areas tie within 1e-9
/// um2.
#[derive(Clone, Copy, Debug)]
pub struct MinArea<'a> {
    lib: &'a MatchLib,
    /// The larger of the inverter, the 2-input AND and the 2-input XOR.
    gate: f64,
}

impl<'a> MinArea<'a> {
    /// The model over `lib`.
    #[must_use]
    pub fn new(lib: &'a MatchLib) -> MinArea<'a> {
        let est = lib.estimate();
        let gate = est
            .and2_um2
            .into_iter()
            .chain(est.xor2_um2)
            .fold(lib.inverter().1, f64::max);
        MinArea { lib, gate }
    }

    fn area(&self, cell: LibCellId) -> f64 {
        // Every cell the cover prices came from a match or a group of this library, which
        // only read cells with a finite area. A NaN price would never win a comparison, so a
        // missing area would drop the cell silently: the assertion catches it in debug builds.
        let a = self.lib.cell_area(cell);
        debug_assert!(a.is_some(), "a priced cell has an area");
        a.unwrap_or(f64::NAN)
    }
}

impl CostModel for MinArea<'_> {
    fn cell(&self, cell: LibCellId, _at: Site<'_>) -> f64 {
        self.area(cell)
    }

    fn inverter(&self, _at: Site<'_>) -> f64 {
        self.lib.inverter().1
    }

    fn flop_complement(&self, extra_um2: f64, _at: Site<'_>) -> f64 {
        extra_um2
    }

    fn group(&self, cell: LibCellId, _at: Site<'_>) -> f64 {
        self.area(cell)
    }

    fn group_share(&self, total: f64, mine: f64, all: f64) -> f64 {
        total * mine / all
    }

    fn share(&self, flow: f64, uses: f64) -> f64 {
        flow / uses
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "a cut has at most six leaves, the count is exact in f64"
    )]
    fn cut(&self, tt: u64, k: u8) -> f64 {
        self.lib.matches(tt, k).first().map_or(
            self.gate * usize::from(k).saturating_sub(1).max(1) as f64,
            |m| m.area,
        )
    }

    fn tie(&self) -> f64 {
        AREA_TIE
    }
}

/// The answers of a cost model to [`CostModel::cut`], cached by `(k, tt)` for one enumeration.
pub(super) struct CutCache<'a> {
    pub(super) cost: &'a dyn CostModel,
    cache: BTreeMap<(u8, u64), f64>,
}

impl<'a> CutCache<'a> {
    pub(super) fn new(cost: &'a dyn CostModel) -> CutCache<'a> {
        CutCache {
            cost,
            cache: BTreeMap::new(),
        }
    }

    pub(super) fn cut(&mut self, tt: u64, k: u8) -> f64 {
        let cost = self.cost;
        *self.cache.entry((k, tt)).or_insert_with(|| cost.cut(tt, k))
    }
}
