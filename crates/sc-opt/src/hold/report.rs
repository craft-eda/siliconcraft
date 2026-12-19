//! The figures and the report of the hold repair, which the report of the setup repair shares:
//! what a run of the pass `repair_hold` and of the phase `setup` of `optimize` reports.

use schemars::JsonSchema;
use serde::Serialize;

use sc_timing::path::TNS_SCALE;

use crate::buffering::place_changed::ChangedPlaced;

use super::rounds::HoldOut;

/// The setup and hold figures of the design.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct Figures {
    /// The worst setup slack in ps, `null` without a timed endpoint.
    pub setup_wns_ps: Option<f64>,
    /// The total negative setup slack in ps (below slack 0, as `timing.report`).
    pub setup_tns_ps: f64,
    /// The setup endpoints with a negative slack.
    pub violating: u64,
    /// The worst hold slack in ps.
    pub hold_wns_ps: Option<f64>,
    /// The total negative hold slack in ps.
    pub hold_tns_ps: f64,
}

/// The same in fixed point, the figures two states compare by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp {
    pub wns: Option<i64>,
    pub tns: i64,
    pub violating: u64,
    pub hold_wns: Option<i64>,
    pub hold_tns: i64,
}

impl Fp {
    #[must_use]
    pub fn out(self) -> Figures {
        let ps = |v: i64| TNS_SCALE.to_f64(v);
        Figures {
            setup_wns_ps: self.wns.map(ps),
            setup_tns_ps: ps(self.tns),
            violating: self.violating,
            hold_wns_ps: self.hold_wns.map(ps),
            hold_tns_ps: ps(self.hold_tns),
        }
    }
}

/// What one round did.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RoundOut {
    /// The phase: `wns` for the worst-slack phase of the engine, `hold` for the phase `hold`.
    pub phase: String,
    /// The endpoints the round worked on.
    pub endpoints: u64,
    /// The stages read (a stage on several paths once).
    pub stages: u64,
    /// The stages with a candidate.
    pub candidates: u64,
    /// The moves committed.
    pub moves: u64,
    /// The move made, in the phase `setup`: `size_up`, `swap_pins` or `split_load`.
    #[serde(rename = "move", skip_serializing_if = "Option::is_none")]
    pub mv: Option<String>,
    /// What the pass did: `better` (a checkpoint), `worse` (the edit stays while at most 50
    /// passes in a row are not better), `restored` (a last-gasp pass taken back) or `no_move`.
    pub verdict: String,
    /// Whether the verdict of the round was `keep`.
    pub kept: bool,
    /// The figures at the start of the round.
    pub before: Figures,
    /// The figures after the moves (before an undo).
    pub after: Figures,
    /// What undid the round, in the phase `hold`; absent in the phase `setup`.
    #[serde(flatten)]
    pub hold: Option<HoldRoundOut>,
}

/// What undid a round of the phase `hold`.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct HoldRoundOut {
    /// The hold endpoints that made the round be undone (0 when it was kept or undone for
    /// setup): their slack is below zero and below their slack at the start of the command.
    pub hold_endpoints: u64,
    /// The lowest hold slack of those endpoints in ps.
    pub hold_worst_ps: Option<f64>,
    /// The setup endpoints that made the round be undone (0 otherwise): their slack is below
    /// zero and below their slack at the start of the command.
    pub setup_endpoints: u64,
    /// The lowest setup slack of those endpoints in ps.
    pub setup_worst_ps: Option<f64>,
    /// Whether the round was kept by its own figures but taken back because the placement of
    /// the changed cells harmed the design with it (`OPT0066`).
    pub dropped_by_placement: bool,
}

/// Why the command stopped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    /// No endpoint is below the margin.
    #[default]
    Clean,
    /// No family has a move at any stage of the critical range (setup), or the hold repair
    /// found no move or no gain.
    NoGain,
    /// The setup repair found no better state for its patience (`OPT0144`).
    Patience,
    /// The setup repair made its most passes (`OPT0142`).
    Budget,
    /// The round limit of the phase `hold`.
    RoundLimit,
}

/// The stages left out of the candidates.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct LeftOut {
    /// Stages on the clock network or on ideal or constant nets.
    pub clock: u64,
    /// Stages driven by a fixed cell.
    pub fixed: u64,
    /// Stages the timer could not describe.
    pub shape: u64,
}

/// The output of the phase `hold` and of the phase `setup` of `optimize`.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct RepairTimingOut {
    /// The figures at the start.
    pub start: Figures,
    /// The figures at the end (after the placement of the changed cells, if asked for).
    pub end: Figures,
    /// With `legalize_changed`, the figures after the placement of the changed cells: in the
    /// phase `setup` the end (each pass is judged after its placement), in the phase `hold` after the
    /// placement at the end of the rounds. `null` without it.
    pub after_placement: Option<Figures>,
    /// The rounds.
    pub rounds: Vec<RoundOut>,
    /// The rounds with the verdict `keep`.
    pub kept_rounds: u64,
    /// The rounds with the verdict `back`.
    pub undone_rounds: u64,
    /// The cells resized to a larger cell.
    pub upsized: u64,
    /// The cells resized to a smaller cell.
    pub downsized: u64,
    /// The splits of the load of a driver behind a new buffer.
    pub split_loads: u64,
    /// The swaps of two input pins of a driver.
    pub swapped_pins: u64,
    /// The cell area change of the kept moves in um^2.
    pub area_delta_um2: f64,
    /// Why the command stopped.
    pub stop: Stop,
    /// The stages left out, over the rounds.
    pub left_out: LeftOut,
    /// The phase `hold`: whether the commits were taken back after the placement of the changed
    /// cells. Always false in the phase `setup`.
    pub undone: bool,
    /// The placement of the changed cells, measured from their places before their first move
    /// (phase `setup`: over the kept passes; phase `hold`: a cell taken back counts with 0).
    pub legalized: Option<ChangedPlaced>,
    /// The phase `hold`: the first placement of the changed cells, before any resize was taken
    /// back. `null` in the phase `setup`.
    pub placed_first: Option<ChangedPlaced>,
    /// The phase `hold`: the figures after the last kept round, before the placement of the
    /// changed cells. `null` in the phase `setup`, which has no placement after its rounds.
    pub after_rounds: Option<Figures>,
    /// The phase `hold`: the worst setup slack the placement (and the reverts) lost against the end
    /// of the rounds in ps; negative when it gained. `null` in the phase `setup`.
    pub placement_loss_wns_ps: Option<f64>,
    /// The phase `hold`: the total setup slack lost the same way in ps; 0 in the phase `setup`.
    pub placement_loss_tns_ps: f64,
    /// The phase `hold`: the hold endpoints that made the placement take back all commits (0 when
    /// it did not): slack below zero and below the slack at the start.
    pub placement_hold_endpoints: u64,
    /// The lowest hold slack of those endpoints in ps.
    pub placement_hold_worst_ps: Option<f64>,
    /// The kept rounds that stay with their placement: in the phase `setup` all of them, in the
    /// phase `hold` all of them or the largest prefix whose placement does no harm (`OPT0066`); 0
    /// when none does. `null` without `legalize_changed`.
    pub placement_kept_rounds: Option<u64>,
    /// The placements of the changed cells made: one per pass that resized a cell in the phase
    /// `setup`, the first one included in the phase `hold`.
    pub placements_tried: u64,
    /// The phase `hold`: the buffers, sizes and removals. `null` in the phase `setup`.
    pub hold: Option<HoldOut>,
}
