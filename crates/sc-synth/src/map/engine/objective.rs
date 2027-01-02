//! What a cover pass asks of an objective, and nothing of what the objective stands for.
//!
//! The passes of the engine (the forward pass over the nodes, the selection by reference
//! counts, the exact passes) compare, add and divide values, and read the own cost of an
//! implementation to keep the counts exact. They never name area, delay or any unit. An
//! objective gives the value of a phase of a node ([`Objective::Value`]: a flow in um2 for the
//! area objective, a pair of arrival and flow for a delay objective), how a candidate is made
//! from the values of its leaves, which of two values is better and the own cost of one
//! implementation. A new objective implements this trait; the engine is not touched.
//!
//! The passes are generic over the objective (`O: Objective`), so every call is static and
//! can be inlined: no boxed call stands in a loop over cuts or candidates.
//!
//! Contract of an implementation:
//!
//! - every method is a pure function of its arguments: a price depends on the [`Site`] and
//!   never on a reference count, so `acquire`, `release` and `undo` stay exact inverses;
//! - [`Objective::better`] is strict and total on the values a pass compares (no NaN): of two
//!   equal candidates the pass keeps the earlier one, so a tie never changes the result with
//!   the order of the candidates;
//! - the values of a candidate are added in a fixed order (leaf values in leaf order, then
//!   the own cost), so a sum does not depend on the thread count;
//! - [`Objective::tie`] is in the unit of the own costs and is the tolerance under which an
//!   exact pass takes a change of the cover for none.

use craft_core::id::LibCellId;

use crate::map::cost::Site;
use crate::map::engine::cuts::MAX_LEAVES;

/// The wiring that leaves the inputs of a cell in the order of its group.
pub(in crate::map) const IDENTITY: [u8; MAX_LEAVES] = [0, 1, 2, 3, 4, 5];

/// What a pass of the cover engine asks of its objective.
///
/// Every value method gets the [`Site`] of the implementation (the node, the phase, the leaves
/// in master pin order and the estimated uses), so an objective reads from it whatever it
/// prices by: a cost model for area, the arrival of each input and the load for a delay. The
/// engine hands over the shared values of the leaves and takes a value back; it never builds one
/// from an own cost. The `own_*` costs are a separate number, the one the exact passes add up
/// to keep their counts.
pub(in crate::map) trait Objective: Sync {
    /// The value of one phase of one node: what a forward pass computes and compares.
    type Value: Copy + Send + Sync;

    /// The value of a phase nothing implements.
    fn none(&self) -> Self::Value;
    /// Whether `v` is the value of an implemented phase.
    fn is_some(&self, v: &Self::Value) -> bool;
    /// The value of a phase that is a source (a cut point, the constant), at `at`: the node and
    /// phase, no leaves.
    fn source(&self, at: Site<'_>) -> Self::Value;
    /// Whether `a` is strictly better than `b`. A tie is not better: the earlier candidate
    /// stays.
    fn better(&self, a: &Self::Value, b: &Self::Value) -> bool;
    /// The part of the value `v` of a leaf that one of its `uses` readers pays.
    fn share(&self, v: Self::Value, uses: f64) -> Self::Value;
    /// The value of the cell `cell` at `at`, read through the shared values `leaves` of its
    /// inputs, in master pin order (the order of `at.leaves`).
    fn cell(&self, cell: LibCellId, at: Site<'_>, leaves: &[Self::Value]) -> Self::Value;
    /// The value of a wire at `at` from a leaf of shared value `leaf`: no cell, the value of the
    /// leaf, except that an objective with a required time may find it too late for `at`.
    fn wire(&self, leaf: Self::Value, at: Site<'_>) -> Self::Value;
    /// The value of the phase `v` of the node at `at` (whose one leaf is the other phase)
    /// through an inverter. Whether the complement of this node is something else than an
    /// inverter (the second output of the twin cell of a flop) is the objective's to know: it
    /// answers from the site, with the tables it was built with.
    fn inverted(&self, v: Self::Value, at: Site<'_>) -> Self::Value;
    /// The value of output `out` (its position among the output pins) of the cell with several
    /// outputs `cell` for the root at `at`, read through the shared values `leaves` of its
    /// inputs in cell input order; the estimated uses of this root (`mine`) among those of both
    /// roots (`all`).
    fn group(
        &self,
        cell: LibCellId,
        out: usize,
        at: Site<'_>,
        leaves: &[Self::Value],
        mine: f64,
        all: f64,
    ) -> Self::Value;

    /// The own cost of the cell `cell` placed at `at`.
    fn own_cell(&self, cell: LibCellId, at: Site<'_>) -> f64;
    /// The own cost of the inverter at `at`, which reads the other phase of its node: the
    /// price of the complement of a flop that has a twin cell is the objective's to give here.
    fn own_inverter(&self, at: Site<'_>) -> f64;
    /// The own cost of a cell with several outputs at `at`.
    fn own_group(&self, cell: LibCellId, at: Site<'_>) -> f64;
    /// The tolerance in the unit of the own costs under which two sums tie.
    fn tie(&self) -> f64;

    // ---- marks ----

    /// The mark of a used (node, phase): what an exact pass keeps for it next to the reference
    /// counts, and re-derives from the marks of the leaves of its implementation. `()` for the
    /// area objective, which keeps nothing; the arrival for a delay objective. The exact passes
    /// that run in rounds are bound to `Mark = ()`.
    type Mark: Copy + Send + Sync + PartialEq + PartialOrd;

    /// The mark of a phase nothing implements.
    fn mark_none(&self) -> Self::Mark;
    /// The mark of a source (a cut point, the constant) at `at`.
    fn mark_source(&self, at: Site<'_>) -> Self::Mark;
    /// The mark of `cell` at `at` from the marks of its leaves, in master pin order.
    fn mark_cell(&self, cell: LibCellId, at: Site<'_>, leaves: &[Self::Mark]) -> Self::Mark;
    /// The mark of output `out` of a cell with several outputs at `at`, from the marks of its
    /// inputs in cell input order.
    fn mark_group(
        &self,
        cell: LibCellId,
        out: usize,
        at: Site<'_>,
        leaves: &[Self::Mark],
    ) -> Self::Mark;
    /// The wiring of the inputs of a cell with several outputs for the marks of its leaves (in
    /// cell input order): `perm[slot]` is the leaf on that input slot of the cell, a permutation
    /// that keeps every output function. `at` is a root of the group, which names its two
    /// outputs. The one function that the forward marks, the required-time walk and the
    /// emitted netlist all read, so the three agree. The identity by default (the area
    /// objective).
    fn wiring(&self, _cell: LibCellId, _at: Site<'_>, _leaves: &[Self::Mark]) -> [u8; MAX_LEAVES] {
        IDENTITY
    }
    /// The mark of the inverter at `at` on the other phase, whose mark is `other`.
    fn mark_inverted(&self, other: Self::Mark, at: Site<'_>) -> Self::Mark;
    /// Whether phase `at` may carry `mark`: it is a mark of an implemented phase and meets the
    /// required time of its own, and, when `inv` is the site of the other phase as a used
    /// inverter on `at`, that inverter then still fits. The area objective admits everything.
    fn admits(&self, at: Site<'_>, mark: Self::Mark, inv: Option<Site<'_>>) -> bool;
    /// Whether phase `at` may carry `mark` when `inv`, the site of the other phase, is to become
    /// an inverter on it (the swap of the two phases): `at` meets its own required time and the
    /// inverter meets the required time that the users of its phase other than an inverter on
    /// it ask.
    fn admits_swap(&self, at: Site<'_>, mark: Self::Mark, inv: Site<'_>) -> bool;
    /// Whether the phase `at` may be an output of the cell `cell` with several outputs with
    /// the value `v` that the cell gives it in a flow pass; `alone` says that no cell with one
    /// output, wire or inverter implements the node in this pass. Everything by default; a
    /// delay objective with a margin for such cells refuses a root inside the critical range.
    fn admits_group(
        &self,
        _at: Site<'_>,
        _v: &Self::Value,
        _alone: bool,
        _cell: LibCellId,
    ) -> bool {
        true
    }
    /// Whether the objective may refuse a cell with several outputs at a root
    /// ([`Objective::admits_group_mark`]); an exact pass asks the roots only then.
    fn guards_groups(&self) -> bool {
        false
    }
    /// The same question in an exact pass, for the mark the cell gives the phase; `alone` says
    /// that the root has no other implementation.
    fn admits_group_mark(
        &self,
        _at: Site<'_>,
        _mark: Self::Mark,
        _alone: bool,
        _cell: LibCellId,
    ) -> bool {
        true
    }
}
