//! The objectives of the cover engine ([`Objective`]).
//!
//! [`AreaObjective`] is the area flow of Manohararajah et al. (2006) with exact area for the
//! counts: a value is a flow in the unit of the cost model, a leaf's flow is shared among its
//! uses, a group's flow among its roots in proportion to their uses. It prices through a
//! [`CostModel`]; the model is a type parameter, so the calls are static when the model is a
//! concrete type.

use sc_core::id::LibCellId;

use sc_api::diag::Diagnostic;

use super::cost::{CostModel, Site};
use super::cover::Timed;
use super::engine::objective::Objective;
use super::engine::state::{cover_on, timed_cover as timed_cover_on};
use super::engine::{CoverInput, CoverResult};

/// The area cover of the engine (`AreaFlowEngine`) with the prices of `cost`.
pub(super) fn area_cover<C: CostModel + ?Sized>(
    input: &CoverInput<'_>,
    cost: &C,
) -> Result<CoverResult, Diagnostic> {
    cover_on(input, &AreaObjective::new(cost))
}

/// The cover under required times of the engine with the area prices of `cost`.
pub(super) fn timed_cover<C: CostModel + ?Sized>(
    input: &CoverInput<'_>,
    timed: &Timed<'_>,
    cost: &C,
) -> Result<CoverResult, Diagnostic> {
    timed_cover_on(input, timed, &AreaObjective::new(cost))
}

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

    fn source(&self, _: Site<'_>) -> f64 {
        0.0
    }

    fn better(&self, a: &f64, b: &f64) -> bool {
        a < b
    }

    fn share(&self, v: f64, uses: f64) -> f64 {
        self.cost.share(v, uses)
    }

    fn cell(&self, cell: LibCellId, at: Site<'_>, leaves: &[f64]) -> f64 {
        let own = self.cost.cell(cell, at);
        let mut s = 0.0;
        for l in leaves {
            s += l;
        }
        own + s
    }

    fn wire(&self, leaf: f64) -> f64 {
        leaf
    }

    fn inverted(&self, v: f64, at: Site<'_>, twin: Option<f64>) -> f64 {
        v + match twin {
            Some(extra) => self.cost.flop_complement(extra, at),
            None => self.cost.inverter(at),
        }
    }

    fn group(
        &self,
        cell: LibCellId,
        _out: usize,
        at: Site<'_>,
        leaves: &[f64],
        mine: f64,
        all: f64,
    ) -> f64 {
        let mut total = self.cost.group(cell, at);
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
