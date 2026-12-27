//! What a step reports: one row per pass, one count per move.

use sc_timing::SlackFigures;

use crate::pass_placer::PlacerNotes;

/// Why a phase stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// No endpoint is below the margin.
    Clean,
    /// Every endpoint below the margin was tried; some may stay below it.
    Done,
    /// The best state did not improve for the patience of the phase (`OPT0144`).
    Patience,
    /// The phase made its most passes (`OPT0142`).
    Budget,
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
    /// The pass of the main phase at which it left the worst endpoint stuck and ended for a
    /// rebuffer where it stalled, with the endpoints below 0 then; none when it ran to its end.
    pub stalled: Option<(u64, u64)>,
    /// The notes of the placer that the command has raised after the step (`legalize` on): the
    /// ones raised before it, and those of the placer it built.
    pub placer: PlacerNotes,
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
            stalled: None,
            placer: PlacerNotes::default(),
        }
    }
}

impl StepReport {
    /// The report of this step followed by `next` on the same design: the rows of `next` are
    /// numbered on from the endpoints of this one and their area is counted from the start of
    /// this one, `next` starting `offset_fp` (fixed point sites) above it; the moves add up by
    /// name; the start is this one's, the end, the stop and the stall that of `next`.
    #[must_use]
    pub fn then(mut self, next: StepReport, offset_fp: i64) -> StepReport {
        self.placer.model |= next.placer.model;
        self.placer.start |= next.placer.start;
        let base = self.rows.iter().map(|r| r.endpoint).max().unwrap_or(0);
        self.rows.extend(next.rows.into_iter().map(|mut r| {
            r.endpoint += base;
            r.area_fp += offset_fp;
            r
        }));
        for m in next.moves {
            match self.moves.iter_mut().find(|x| x.name == m.name) {
                Some(x) => {
                    x.tried += m.tried;
                    x.kept += m.kept;
                    x.undone += m.undone;
                }
                None => self.moves.push(m),
            }
        }
        self.stop = next.stop;
        self.syncs += next.syncs;
        self.restores += next.restores;
        self.checkpoints += next.checkpoints;
        self.end_fig = next.end_fig;
        self.area_fp = next.area_fp + offset_fp;
        self.left.clock += next.left.clock;
        self.left.fixed += next.left.fixed;
        self.left.shape += next.left.shape;
        self.stalled = next.stalled;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(endpoint: u32, area_fp: i64) -> PassRow {
        PassRow {
            phase: Phase::Legacy,
            endpoint,
            pass: 1,
            mv: Some("size_up"),
            verdict: Verdict::Better,
            before: Fig::default(),
            after: Fig::default(),
            area_fp,
            up_down: (1, 0),
        }
    }

    fn mv(name: &'static str, tried: u64) -> MoveCount {
        MoveCount {
            name,
            tried,
            kept: tried,
            undone: 0,
        }
    }

    #[test]
    fn a_second_step_is_numbered_and_counted_on_from_the_first() {
        let mut a = StepReport {
            rows: vec![row(1, 5), row(2, 9)],
            moves: vec![mv("size_up", 2)],
            syncs: 2,
            area_fp: 9,
            stalled: Some((2, 7)),
            ..StepReport::default()
        };
        a.start_fig.violating = 7;
        let mut b = StepReport {
            rows: vec![row(1, 3)],
            moves: vec![mv("buffer", 1), mv("size_up", 1)],
            stop: Stop::Patience,
            syncs: 1,
            area_fp: 3,
            ..StepReport::default()
        };
        b.start_fig.violating = 6;
        b.end_fig.violating = 4;
        let m = a.then(b, 20);
        let ends: Vec<(u32, i64)> = m.rows.iter().map(|r| (r.endpoint, r.area_fp)).collect();
        assert_eq!(ends, [(1, 5), (2, 9), (3, 23)]);
        let moves: Vec<(&str, u64)> = m.moves.iter().map(|x| (x.name, x.tried)).collect();
        assert_eq!(moves, [("size_up", 3), ("buffer", 1)]);
        assert_eq!(m.syncs, 3);
        assert_eq!(m.area_fp, 23);
        assert_eq!(m.stop, Stop::Patience);
        assert_eq!(m.stalled, None);
        assert_eq!(m.start_fig.violating, 7);
        assert_eq!(m.end_fig.violating, 4);
    }
}
