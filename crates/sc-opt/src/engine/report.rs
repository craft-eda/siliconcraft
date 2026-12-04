//! What a step reports: one row per pass, one count per move.

use sc_timing::SlackFigures;

/// Why a phase stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// No endpoint is below the margin.
    Clean,
    /// Every endpoint below the margin was tried; some may stay below it.
    Done,
    /// The fix rate stayed below its threshold at two checks in a row.
    FixRate,
}

/// The setup figures at one state, exact.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fig {
    /// The worst slack at `TNS_SCALE`, none without a timed endpoint.
    pub wns: Option<i64>,
    /// The total negative slack at `TNS_SCALE`.
    pub tns: i64,
    /// The endpoints below 0.
    pub violating: u64,
}

/// The phase of a pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The main phase.
    Legacy,
    /// The last gasp.
    LastGasp,
    /// The Vt swap of the critical cells, made once at the end.
    CritVtSwap,
}

/// What a pass came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The pass is better than the checkpoint: it is the new checkpoint.
    Better,
    /// Not better: the edit stays while the count of such passes lasts.
    Worse,
    /// A last-gasp pass that lowered the worst slack or the total: taken back at once.
    Restored,
    /// No move at any driver of the path.
    NoMove,
}

/// One pass.
#[derive(Clone, Debug)]
pub struct PassRow {
    /// The phase.
    pub phase: Phase,
    /// The endpoint of the pass, counted from 1 in the phase.
    pub endpoint: u32,
    /// The pass at the endpoint, from 1.
    pub pass: u32,
    /// The move made, none for no move.
    pub mv: Option<&'static str>,
    /// What it came to.
    pub verdict: Verdict,
    /// The figures before the pass.
    pub before: Fig,
    /// The figures after it.
    pub after: Fig,
    /// The cell area added since the start of the step, in fixed point sites.
    pub area_fp: i64,
    /// The resizes of the pass to a larger and to a smaller cell.
    pub up_down: (u32, u32),
}

/// What one move did.
#[derive(Clone, Debug)]
pub struct MoveCount {
    /// The name of the move.
    pub name: &'static str,
    /// The edits made.
    pub tried: u64,
    /// Those of the passes a checkpoint kept.
    pub kept: u64,
    /// Those a restore took back.
    pub undone: u64,
}

/// The stages left out of the moves, as `Class` counts them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    /// Stages on the clock network or on ideal or constant nets.
    pub clock: u64,
    /// Stages driven by a fixed cell.
    pub fixed: u64,
    /// Stages the timer could not describe, or that are a port.
    pub shape: u64,
    /// Buffer plans refused because they need a new port.
    pub punch: u64,
}

/// The report of a step.
#[derive(Clone, Debug)]
pub struct StepReport {
    /// The passes, in order.
    pub rows: Vec<PassRow>,
    /// The moves, in the order they were first made.
    pub moves: Vec<MoveCount>,
    /// Why the main phase stopped.
    pub stop: Stop,
    /// The timer syncs of the step.
    pub syncs: u64,
    /// The restores of the step.
    pub restores: u64,
    /// The checkpoints of the step.
    pub checkpoints: u64,
    /// The figures at the start.
    pub start_fig: SlackFigures,
    /// The figures at the end.
    pub end_fig: SlackFigures,
    /// The cell area added at the start and the end, fixed point sites: the end.
    pub area_fp: i64,
    /// The stages left out, over the passes.
    pub left: LeftOut,
    /// The slack histogram at the start.
    pub start_bins: [f64; 5],
}

impl Default for StepReport {
    /// The report of a step that did nothing.
    fn default() -> Self {
        let none = SlackFigures {
            wns: None,
            tns: 0,
            violating: 0,
            hold_wns: None,
            hold_tns: 0,
        };
        StepReport {
            rows: Vec::new(),
            moves: Vec::new(),
            stop: Stop::Clean,
            syncs: 0,
            restores: 0,
            checkpoints: 0,
            start_fig: none,
            end_fig: none,
            area_fp: 0,
            left: LeftOut::default(),
            start_bins: [0.0; 5],
        }
    }
}
