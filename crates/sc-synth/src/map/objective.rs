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
#[cfg(test)]
use super::cover::Timed;
use super::engine::objective::Objective;
use super::engine::state::cover_on;
#[cfg(test)]
use super::engine::state::legacy::timed_cover_c as timed_cover_on;
use super::engine::{CoverInput, CoverResult};
use crate::matchlib::FlopTwin;

/// The area cover of the engine (`AreaFlowEngine`) with the prices of `cost`.
pub(super) fn area_cover<C: CostModel + ?Sized>(
    input: &CoverInput<'_>,
    cost: &C,
) -> Result<CoverResult, Diagnostic> {
    cover_on(input, &AreaObjective::new(cost, input.flop_qn))
}

/// The cover under required times of the engine with the area prices of `cost`: the clock path,
/// kept for the test that compares it with the delay objectives.
#[cfg(test)]
pub(super) fn timed_cover<C: CostModel + ?Sized>(
    input: &CoverInput<'_>,
    timed: &Timed<'_>,
    cost: &C,
) -> Result<CoverResult, Diagnostic> {
    timed_cover_on(input, timed, &AreaObjective::new(cost, input.flop_qn))
}

/// The area-flow objective over the prices of a cost model.
pub(super) struct AreaObjective<'a, C: CostModel + ?Sized> {
    cost: &'a C,
    /// The flop sources (node ID, ascending) whose complement is the second output of a twin
    /// cell, and the twin: the price of that complement is its extra area, not an inverter.
    flop_qn: &'a [(u32, FlopTwin)],
}

impl<'a, C: CostModel + ?Sized> AreaObjective<'a, C> {
    /// The objective that prices through `cost`.
    pub(super) fn new(cost: &'a C, flop_qn: &'a [(u32, FlopTwin)]) -> Self {
        AreaObjective { cost, flop_qn }
    }

    /// The extra area of the twin of the flop source at `at`, when `at` is its complement.
    fn twin_extra(&self, at: &Site<'_>) -> Option<f64> {
        if at.phase != 1 {
            return None;
        }
        self.flop_qn
            .binary_search_by_key(&at.node, |x| x.0)
            .ok()
            .map(|i| self.flop_qn[i].1.extra_um2)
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

    fn wire(&self, leaf: f64, _: Site<'_>) -> f64 {
        leaf
    }

    fn inverted(&self, v: f64, at: Site<'_>) -> f64 {
        v + self.own_inverter(at)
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
        match self.twin_extra(&at) {
            // The complement of a source with a twin cell: its second output.
            Some(extra) => self.cost.flop_complement(extra, at),
            None => self.cost.inverter(at),
        }
    }

    fn own_group(&self, cell: LibCellId, at: Site<'_>) -> f64 {
        self.cost.group(cell, at)
    }

    fn tie(&self) -> f64 {
        self.cost.tie()
    }

    type Mark = ();

    fn mark_none(&self) {}

    fn mark_source(&self, _: Site<'_>) {}

    fn mark_cell(&self, _: LibCellId, _: Site<'_>, _: &[()]) {}

    fn mark_group(&self, _: LibCellId, _: usize, _: Site<'_>, _: &[()]) {}

    fn mark_inverted(&self, (): (), _: Site<'_>) {}

    fn admits(&self, _: Site<'_>, (): (), _: Option<Site<'_>>) -> bool {
        true
    }

    fn admits_swap(&self, _: Site<'_>, (): (), _: Site<'_>) -> bool {
        true
    }
}
