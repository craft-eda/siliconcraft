//! The objectives of the cover engine ([`Objective`]).
//!
//! [`AreaObjective`] is the area flow of Manohararajah et al. (2006) with exact area for the
//! counts: a value is a flow in the unit of the cost model, a leaf's flow is shared among its
//! uses, a group's flow among its roots in proportion to their uses. It prices through a
//! [`CostModel`]; the model is a type parameter, so the calls are static when the model is a
//! concrete type.

use sc_core::id::LibCellId;

use super::cost::{CostModel, Site};
use super::engine::objective::Objective;

/// The area-flow objective over the prices of a cost model.
pub(super) struct AreaObjective<'a, C: CostModel + ?Sized> {
    cost: &'a C,
}

impl<'a, C: CostModel + ?Sized> AreaObjective<'a, C> {
    /// The objective that prices through `cost`.
    pub(super) fn new(cost: &'a C) -> Self {
        AreaObjective { cost }
    }
}

impl<C: CostModel + ?Sized> Objective for AreaObjective<'_, C> {
    type Value = f64;

    fn none(&self) -> f64 {
        f64::INFINITY
    }

    fn is_some(&self, v: &f64) -> bool {
        v.is_finite()
    }

    fn source(&self) -> f64 {
        0.0
    }

    fn better(&self, a: &f64, b: &f64) -> bool {
        a < b
    }

    fn share(&self, v: f64, uses: f64) -> f64 {
        self.cost.share(v, uses)
    }

    fn cell(&self, own: f64, leaves: &[f64]) -> f64 {
        let mut s = 0.0;
        for l in leaves {
            s += l;
        }
        own + s
    }

    fn wire(&self, leaf: f64) -> f64 {
        leaf
    }

    fn inverted(&self, v: f64, own: f64) -> f64 {
        v + own
    }

    fn group(&self, own: f64, leaves: &[f64], mine: f64, all: f64) -> f64 {
        let mut total = own;
        for l in leaves {
            total += l;
        }
        self.cost.group_share(total, mine, all)
    }

    fn own_cell(&self, cell: LibCellId, at: Site<'_>) -> f64 {
        self.cost.cell(cell, at)
    }

    fn own_inverter(&self, at: Site<'_>) -> f64 {
        self.cost.inverter(at)
    }

    fn own_flop_complement(&self, extra: f64, at: Site<'_>) -> f64 {
        self.cost.flop_complement(extra, at)
    }

    fn own_group(&self, cell: LibCellId, at: Site<'_>) -> f64 {
        self.cost.group(cell, at)
    }

    fn tie(&self) -> f64 {
        self.cost.tie()
    }
}
