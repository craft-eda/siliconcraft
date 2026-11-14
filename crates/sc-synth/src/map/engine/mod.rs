//! The cover engines: algorithms that choose the cells of a module on the shared candidates.
//!
//! An engine reads a [`CoverInput`] (the cuts, the library, the demands, the groups and, for a
//! delay cover, the timed inputs) and prices through a [`CostModel`]. [`AreaFlowEngine`] is the
//! area-flow pass with its exact passes, and the same under required times when the input
//! carries [`Timed`]. The public `cover*` functions of `cover.rs` are thin wrappers over it.
//!
//! Under it, the engine core that the passes share: [`body`] is the view of a module (dense local
//! index, uses, levels, waves, an active set) and [`cuts`] the cut enumeration over its waves
//! into one store, generic over the ranking. The core knows nothing of area or delay.

pub(super) mod body;
pub(super) mod cuts;
pub(super) mod pass;
#[cfg(test)]
mod tests;

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_bit::{BModuleId, BitIr, Lit};

use super::cost::{CostKind, CostModel, MinArea};
use super::cover::{Cover, Timed, area_cover, timed_cover};
use super::cuts::Cuts;
use super::multi::Group;
use crate::matchlib::{FlopTwin, MatchLib};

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
    /// The cells with several outputs the cover may take.
    pub groups: &'a [Group],
    /// The exact passes after the area-flow pass.
    pub exact: u8,
    /// The sources that are flops with a twin cell: the node (raw ID) and the twin, ascending
    /// by node. The complement of such a source is the
    /// second output of the twin and costs that area in place of an inverter. Empty: every
    /// complement of a source is an inverter.
    pub flop_qn: &'a [(u32, FlopTwin)],
    /// The timed inputs of a delay cover; `None` for an area cover.
    pub timed: Option<&'a Timed<'a>>,
    /// The step's live handle, when the passes of the cover are timed as phases (see
    /// [`super::map_design_live`]); the caller gives it only when no other cover runs at the
    /// same time, because phases open and close on the thread of the step.
    pub live: Option<&'a Live>,
}

/// An algorithm that covers a module.
pub trait CoverEngine: Send + Sync {
    /// The cover of `input` priced by `cost`, with its objective and the statistics of the
    /// engine.
    ///
    /// # Errors
    /// `SYN0405` (`SYN0407` when all are special-purpose cells) when only cells that may not be
    /// chosen cover a node, `SYN0401` when no cell covers it, `SYN0411` when a delay cover
    /// misses a required time after a pass.
    fn cover(
        &self,
        input: &CoverInput<'_>,
        cost: &dyn CostModel,
    ) -> Result<CoverResult, Diagnostic>;
}

/// The area-flow pass followed by exact passes (Manohararajah et al. 2006, Mishchenko et al.
/// 2007), under required times when `CoverInput::timed` is set.
#[derive(Clone, Copy, Debug, Default)]
pub struct AreaFlowEngine;

impl CoverEngine for AreaFlowEngine {
    fn cover(
        &self,
        input: &CoverInput<'_>,
        cost: &dyn CostModel,
    ) -> Result<CoverResult, Diagnostic> {
        match input.timed {
            None => area_cover(input, cost),
            Some(t) => timed_cover(input, t, cost),
        }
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
}

/// An engine with the cost model it runs on, as `map.cost_model` selects them together.
pub struct Mapper<'a> {
    engine: Box<dyn CoverEngine + 'a>,
    cost: Box<dyn CostModel + 'a>,
}

impl Mapper<'_> {
    /// Covers `input` with the engine on the model.
    ///
    /// # Errors
    /// As [`CoverEngine::cover`].
    pub fn cover(&self, input: &CoverInput<'_>) -> Result<CoverResult, Diagnostic> {
        self.engine.cover(input, &*self.cost)
    }

    /// The model, for the cut ranking and the flop builds.
    #[must_use]
    pub fn cost(&self) -> &dyn CostModel {
        &*self.cost
    }
}

impl CostKind {
    /// The engine and the model of this kind over the usable library.
    #[must_use]
    pub fn mapper<'a>(self, lib: &'a MatchLib) -> Mapper<'a> {
        let engine: Box<dyn CoverEngine + 'a> = match self {
            CostKind::Area => Box::new(AreaFlowEngine),
        };
        Mapper {
            engine,
            cost: Box::new(MinArea::new(lib)),
        }
    }
}
