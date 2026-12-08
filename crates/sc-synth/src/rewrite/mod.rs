//! The region-rewrite engine on the mapped netlist: the scoped round that the stage `remap` of `synthesize` and
//! The stage `map` with `map.scope = critical | noncritical` run.
//!
//! This is the region path of the timing remap. It is not the interface of the plug-ins of
//! the window engine (`resub`, `rematch`), which have their own: a window engine replaces this
//! round for them and for the remap, and [`RemapGenerator`] is not to be grown for them.
//!
//! One round reads the regions from the netlist as it is now (`net_region`), covers them apart
//! under the times of a [`sc_timing::GainView`], splices the covers into one transaction in region order
//! and checks each region by simulation before the transaction commits (`rewrite_round`).
//!
//! - [`EngineState`] carries the gates of each module, the net view and the next names across
//!   the rounds of a loop, with one undo record;
//! - [`RemapGenerator`] is the timing remap (the critical region, the area recovery): where a
//!   round starts, how far its regions grow and how one is covered;
//! - [`run_rounds`] is the round loop of the netlist target on the generic driver of
//!   `sc_pass::rewrite` (`drive` for the loop, `run_round` for the waves; `NetTarget` and `NetGen`
//!   are the target and the generator): the loop over `rewrite_round` with a mark per round,
//!   the commit and sync of the splices, and the [`RoundHooks`] of the caller (`after_splice`,
//!   `judge`, `replan`);
//! - [`BitTarget`] is the Bit IR as a target of the same driver (`Layout::Claims`, dirty seeding),
//!   one session on the stored body whose `replace` is the one edit path, [`BitFold`] its first
//!   generator and [`RewriteRefinement`] the check of a pass that adds nodes;
//! - [`ExpandTarget`] is the Word IR as a target of the expand passes (`Layout::Disjoint`, chunks of ops costed by their entries);
//! - [`Hooks`] are the test faults, all off unless a test sets one (feature `testing`);
//! - the callers keep what needs the timer and the commands: the timer view, `dont_touch` and
//!   the sizing of the cells a round made.

mod bit;
pub(crate) mod bit_check;
mod bit_dar;
mod bit_loops;
mod bit_refactor;
mod bit_resub;
mod bit_rwr;
mod driver;
mod generator;
mod hooks;
mod report;
mod round;
mod state;
mod word;

pub use bit::{
    BitCfg, BitFaults, BitFold, BitGraph, BitRepl, BitSpliced, BitTarget, BitWindow, FoldReport,
    GraphPrice, fold_constants, price_graph,
};
pub use bit_check::{CompactionRefinement, Renumbering, RewriteRefinement};
pub use bit_dar::{DarRefactorGen, DarRewriteGen};
pub use bit_refactor::RefactorGen;
pub use bit_resub::ResubGen;
pub use bit_rwr::RewriteGen;
pub use driver::{
    Ended, Flow, Next, RoundEdit, RoundError, RoundHooks, Rounds, Verdict, area_delta, run_rounds,
};
pub use generator::{RemapGenerator, Selector};
#[cfg(feature = "testing")]
pub use hooks::Armed;
pub use hooks::Hooks;
pub use report::{NoopWhy, Planned, ScopeReport};
pub use sc_pass::rewrite::{Layout, Seeding};
pub use state::{EngineState, fixed_names};
pub use word::{
    ExpandCost, ExpandGen, ExpandOut, ExpandRule, ExpandTarget, ExpandWindow, RuleGen, read_item,
    resolve_chains,
};
