//! The engine of the timing optimiser: the legacy setup repair on the journal of the kernel.
//!
//! - `read`: reads a stage of a worst path from the timer.
//! - `moves`: the moves, one generator each, in the choice rules of the published resizer.
//! - `family`: [`Edit`], the closed set of edits.
//! - `apply`: the only writer of the engine.
//! - `legacy`: [`Search`], the endpoint search with its journal, and the rules it judges by.
//! - `report`: [`StepReport`].
//! - `pass`: [`RepairSetup`], the step as a pass on a netlist.

pub mod apply;
pub mod bufsel;
pub mod buftree;
pub mod clone;
pub mod crit;
pub mod cross;
pub mod drv;
pub mod elmore;
pub mod family;
pub mod legacy;
pub mod moves;
pub mod pass;
pub mod read;
pub mod rebuf;
pub mod report;
pub mod unbuffer;
pub mod vt;

pub use apply::{Applied, ApplyCx, apply, free};
pub use family::Edit;
pub use legacy::{
    Changes, Due, Judged, Search, SearchCfg, Stall, StopRule, better, fig_of, improves,
    last_gasp_better, revisit_due, stop_before,
};
pub use moves::{LAST_GASP, LEGACY, MoveKind};
pub use pass::{Outcome, RepairSetup};
pub use report::{Fig, LeftOut, MoveCount, PassRow, Phase, StepReport, Stop, Verdict};
