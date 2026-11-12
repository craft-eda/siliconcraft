//! The cover engines: algorithms that choose the cells of a module on the shared candidates.
//!
//! An engine reads a [`CoverInput`] (the cuts, the library, the demands, the groups and, for a
//! delay cover, the timed inputs) and prices through a [`CostModel`]. [`AreaFlowEngine`] is the
//! area-flow pass with its exact passes, and the same under required times when the input
//! carries [`Timed`]. The public `cover*` functions of `cover.rs` are thin wrappers over it.

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit};

use super::cost::CostModel;
use super::cover::{Cover, Timed, area_cover, timed_cover};
use super::cuts::Cuts;
use super::multi::Group;
use crate::matchlib::MatchLib;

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
    /// The timed inputs of a delay cover; `None` for an area cover.
    pub timed: Option<&'a Timed<'a>>,
}

/// An algorithm that covers a module.
pub trait CoverEngine: Send + Sync {
    /// The name of the engine.
    fn name(&self) -> &'static str;

    /// The cover of `input` priced by `cost`, and the number of groups that the last exact pass
    /// found to cost as much as their alternative.
    ///
    /// # Errors
    /// `SYN0405` (`SYN0407` when all are special-purpose cells) when only cells that may not be
    /// chosen cover a node, `SYN0401` when no cell covers it, `SYN0411` when a delay cover
    /// misses a required time after a pass.
    fn cover(
        &self,
        input: &CoverInput<'_>,
        cost: &dyn CostModel,
    ) -> Result<(Cover, u64), Diagnostic>;
}

/// The area-flow pass followed by exact passes (Manohararajah et al. 2006, Mishchenko et al.
/// 2007), under required times when `CoverInput::timed` is set.
#[derive(Clone, Copy, Debug, Default)]
pub struct AreaFlowEngine;

impl CoverEngine for AreaFlowEngine {
    fn name(&self) -> &'static str {
        "area_flow"
    }

    fn cover(
        &self,
        input: &CoverInput<'_>,
        cost: &dyn CostModel,
    ) -> Result<(Cover, u64), Diagnostic> {
        match input.timed {
            None => area_cover(input, cost),
            Some(t) => timed_cover(input, t, cost),
        }
    }
}
