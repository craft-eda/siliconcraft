//! The cover engines: algorithms that choose the cells of a module on the shared candidates.
//!
//! An engine reads a [`CoverInput`] (the cuts, the library, the demands, the groups and, for a
//! delay cover, the timed inputs) and prices through a [`CostModel`]. [`AreaFlowEngine`] is the
//! area-flow pass with its exact passes, and the same under required times when the input
//! carries [`DelayInputs`]. The public `cover*` functions of `cover.rs` are thin wrappers over it.
//!
//! Under it, the engine core that the passes share: `body` is the view of a module (dense local
//! index, uses, levels, waves, an active set) and `cuts` the cut enumeration over its waves
//! into one store, generic over the ranking, `cands` the candidates, `objective` what a pass asks of
//! its objective, `state` the cover state and its passes over any objective. The core
//! (everything but this file) knows nothing of area or delay; this file is where the area
//! objective is plugged in (`AreaFlowEngine`), through `map/objective.rs`.

pub(super) mod body;
pub(super) mod cands;
pub(super) mod cuts;
mod ledger;
mod overlay;
pub use rounds::RoundStats;
pub(super) mod objective;
pub(super) mod pass;
mod rounds;
pub(super) mod state;
#[cfg(test)]
mod tests;

use craft_api::diag::Diagnostic;
use craft_api::live::Live;
use craft_bit::{BModuleId, BitIr, Lit};

use self::cuts::Cuts;
use super::cost::{CostModel, MinArea};
use super::cover::Cover;
use super::multi::Group;
use super::objective::area_cover;
use super::timed::{DelayInputs, delay_cover};
use crate::matchlib::{FlopTwin, MatchLib};

impl CoverInput<'_> {
    /// The literals that the consumers outside the cover read: the demands and both phases of
    /// each role node.
    pub(in crate::map) fn external_reads(&self) -> Vec<Lit> {
        let mut v = self.demands.to_vec();
        for &n in self.role_nodes {
            let node = craft_bit::NodeId::new(n);
            v.push(Lit::new(node, false));
            v.push(Lit::new(node, true));
        }
        v
    }
}

/// What every engine reads, made once per module.
#[derive(Clone, Copy)]
pub struct CoverInput<'a> {
    /// The Bit IR.
    pub ir: &'a BitIr,
    /// The module to cover.
    pub module: BModuleId,
    /// The priority cuts of the module.
    pub cuts: &'a Cuts,
    /// The usable library.
    pub lib: &'a MatchLib,
    /// The literals the cover must implement.
    pub demands: &'a [Lit],
    /// The nodes (raw IDs) of the arithmetic role signals that are gates: each needs a net in
    /// either phase, not a cell of a phase of its own. The area cover takes a use of one in its
    /// phase a demand reads, or the cheaper one when none does. The delay cover reads none.
    pub role_nodes: &'a [u32],
    /// The cells with several outputs the cover may take.
    pub groups: &'a [Group],
    /// The exact passes after the area-flow pass.
    pub exact: u8,
    /// Whether the exact passes of the area cover end at the first one that does not lower the
    /// objective, so that `exact` is the most passes. Off, `exact` passes run. A delay cover
    /// does not read it: its passes run under required times that each pass moves.
    pub exact_stop: bool,
    /// The sources that are flops with a twin cell: the node (raw ID) and the twin, ascending
    /// by node. The complement of such a source is the
    /// second output of the twin and costs that area in place of an inverter. Empty: every
    /// complement of a source is an inverter.
    pub flop_qn: &'a [(u32, FlopTwin)],
    /// The timed inputs of a delay cover; `None` for an area cover.
    pub timed: Option<&'a DelayInputs<'a>>,
    /// The step's live handle, when the passes of the cover are timed as phases (see
    /// [`super::map_design_live`]); the caller gives it only when no other cover runs at the
    /// same time, because phases open and close on the thread of the step.
    pub live: Option<&'a Live>,
    /// The cost of a chunk of the parallel work of the cover (the candidates), as
    /// `by_share` of the mapping sets it for the module: `craft_kernel::TASK_COST` for a module that runs
    /// alone, `u64::MAX` for one that runs as one task among others, so that its candidates
    /// run on its thread and no pool nests inside the pool of modules. The exact passes follow
    /// it: they run in rounds (`rounds.rs`) only with a chunk cost below `u64::MAX` and a pool of
    /// more than one thread.
    pub chunk_cost: u64,
}

/// An algorithm that covers a module.
pub trait CoverEngine: Send + Sync {
    /// The cover of `input` priced by the cost model of the engine, with its objective and the statistics of the
    /// engine.
    ///
    /// # Errors
    /// `SYN0405` (`SYN0407` when all are special-purpose cells) when only cells that may not be
    /// chosen cover a node, `SYN0401` when no cell covers it, `SYN0411` when a delay cover
    /// misses a required time after a pass.
    fn cover(&self, input: &CoverInput<'_>) -> Result<CoverResult, Diagnostic>;

    /// The cost model the engine prices with, for the cut ranking and the flop builds.
    fn cost(&self) -> &dyn CostModel;
}

/// The area-flow pass followed by exact passes (Manohararajah et al. 2006, Mishchenko et al.
/// 2007), under required times when `CoverInput::timed` is set.
///
/// It owns its cost model by value, so every price in the passes is a static call (the passes
/// are generic over the objective, see the trait `Objective` in `engine/objective.rs`); the one dynamic call is the
/// one per module, through [`CoverEngine`].
#[derive(Clone, Copy, Debug)]
pub struct AreaFlowEngine<C: CostModel> {
    cost: C,
}

impl<C: CostModel> AreaFlowEngine<C> {
    /// The engine that prices with `cost`.
    #[must_use]
    pub fn new(cost: C) -> Self {
        AreaFlowEngine { cost }
    }
}

impl<C: CostModel> CoverEngine for AreaFlowEngine<C> {
    fn cover(&self, input: &CoverInput<'_>) -> Result<CoverResult, Diagnostic> {
        match input.timed {
            None => area_cover(input, &self.cost),
            Some(t) => delay_cover(input, t, &self.cost),
        }
    }

    fn cost(&self) -> &dyn CostModel {
        &self.cost
    }
}

/// What an engine returns.
#[derive(Clone, Debug)]
pub struct CoverResult {
    /// The cover. `Cover::area` is the Liberty area of its cells, whatever the model.
    pub cover: Cover,
    /// The Liberty area of the cells in square microns.
    pub cell_area: f64,
    /// The objective of the cost model for the cover (the cell area for `area`).
    pub objective: f64,
    /// What only this engine counts.
    pub stats: EngineStats,
    /// The notes of the engine for this module, in the order it raised them.
    pub notes: Vec<Diagnostic>,
}

/// The statistics of an engine run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EngineStats {
    /// The groups that the last exact pass found to cost as much as their alternative
    /// (`AreaFlowEngine`; 0 for another engine).
    pub ties: u64,
    /// The bytes the tables and candidates of the cover take (`AreaFlowEngine`; 0 for another
    /// engine).
    pub bytes: u64,
    /// The nodes those tables are sized by.
    pub nodes: u64,
    /// The chunks the candidates were made in (1 for a module that runs as one task among
    /// others; see [`CoverInput::chunk_cost`]).
    pub chunks: u64,
    /// What the exact passes did when they ran in rounds (a pool of more than one
    /// thread): one entry for each of the two passes, all 0 for the serial passes.
    pub exact: [RoundStats; 2],
}

/// An engine with the cost model it runs on: the area-flow engine on the cell area.
pub struct Mapper<'a> {
    engine: Box<dyn CoverEngine + 'a>,
}

impl Mapper<'_> {
    /// Covers `input` with the engine on the model.
    ///
    /// # Errors
    /// As [`CoverEngine::cover`].
    pub fn cover(&self, input: &CoverInput<'_>) -> Result<CoverResult, Diagnostic> {
        self.engine.cover(input)
    }

    /// The model, for the cut ranking and the flop builds.
    #[must_use]
    pub fn cost(&self) -> &dyn CostModel {
        self.engine.cost()
    }
}

/// The engine and the model over the usable library.
#[must_use]
pub fn area_mapper(lib: &MatchLib) -> Mapper<'_> {
    area_mapper_with(MinArea::new(lib))
}

/// As [`area_mapper`], with the area model the caller already has (the caller that also ranks
/// cuts with it builds it once).
#[must_use]
pub fn area_mapper_with(cost: MinArea<'_>) -> Mapper<'_> {
    Mapper {
        engine: Box::new(AreaFlowEngine::new(cost)),
    }
}
