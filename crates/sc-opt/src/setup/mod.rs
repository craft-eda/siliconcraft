//! Setup candidates of one stage of a timing path, as plain data and pure functions.
//!
//! A stage is a driver pin on the path and its net. [`candidates`] proposes the moves that
//! speed the stage up (a resize to a larger or smaller cell of the footprint, a split of the
//! non-critical sinks behind one buffer), gives each an estimated path gain, an area change and
//! its claims, and ranks them by one score. Nothing here reads a timer or edits a database: the
//! stage model is [`sc_buffer::StageModel`] and the cell data comes through [`Cells`].
//!
//! - `stage`: [`Stage`], [`Class`], [`Sink`], [`Limits`], [`FanIn`], [`Cells`] and [`Env`]: the
//!   input.
//! - `dirs`: [`Dirs`], the no-flip rule.
//! - `cand`: [`Candidate`], [`Move`], [`Kind`], [`Claims`], the fixed-point units, the score
//!   and [`candidates`].

mod cand;
mod dirs;
mod stage;

pub use cand::{
    AREA_UNIT, Candidate, Claims, FS_PER_PS, FanLoad, Kind, Move, Shares, SwapLoads, best,
    candidates, rank, score, swap_loads,
};
pub use dirs::{Dir, Dirs};
pub use stage::{
    CellData, Cells, Class, Env, FanIn, Limits, NetRef, Next, PinData, Side, Sink, Stage,
};
