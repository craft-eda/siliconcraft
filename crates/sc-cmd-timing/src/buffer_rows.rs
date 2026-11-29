//! The rows of the buffering (`buffer.iter`), from the serial steps of the command in program
//! order.
//!
//! Iteration 0 is the design as the command found it: the violations of the first check and
//! the cell area before the first edit. Iteration 1 is the stale trees taken out and the trees
//! of the nets at the threshold (when the command has that phase or took trees out). The repair
//! rounds follow. A step is shown after the next check, which gives the violations after it; the
//! last round is shown after the final check. The moves, buffers and area come from the step
//! itself (the cell areas of the library), so a row costs no sweep of the design. The cell area
//! of the design is summed once before the first edit, once more when stale trees were taken
//! out, and once more at the end when the recovery took buffers out.
//!
//! `nets_fixed` is the number of nets of a step (those it resized, buffered or gave a tree)
//! that the next check no longer lists: the sets are looked up by net, so the cost follows the
//! moves and the violations.

use std::collections::BTreeSet;

use sc_api::live::Live;
use sc_api::progress::{Kind, buffer_iter};
use sc_core::id::NetId;

use super::repair::Stop;

/// The kinds of move of a row: resize, buffer, port, tree, removed.
const MOVES: usize = 5;

/// A step that was kept and waits for the violations after it.
struct Kept {
    iter: u32,
    buffers: u64,
    moves: [u64; MOVES],
    /// The design nets of each net the step moved.
    nets: Vec<Vec<NetId>>,
}

/// The last row shown: violations, area, the iteration, and the counts of its step.
#[derive(Clone, Copy)]
struct Shown {
    drv: u64,
    area: f64,
    iter: u32,
    fixed: u64,
    buffers: u64,
    moves: [u64; MOVES],
}

/// The state of the rows of one command.
#[derive(Default)]
pub(super) struct Rows {
    /// The command has rows (it repairs).
    on: bool,
    /// The command builds the trees of the nets at the threshold before the rounds.
    tree_phase: bool,
    rounds: u32,
    /// The iteration limit shown with a row; 0 until the first row is out.
    limit: u32,
    /// The rows before the rounds that the iteration of the rounds is shifted by: 1 when the
    /// stale removal or the tree phase made a move, else 0.
    offset: u32,
    /// The cell area before the first edit in um^2.
    area0: f64,
    /// The cell area the kept steps added so far in um^2.
    added: f64,
    /// The violations before the first edit, when the check of the stale trees took them.
    before: Option<u64>,
    removed: u64,
    tree_nets: Vec<Vec<NetId>>,
    pending: Option<Kept>,
    shown: Option<Shown>,
}

/// The `Kind` of the rows.
fn kind() -> &'static Kind {
    buffer_iter()
}

#[allow(clippy::cast_precision_loss, reason = "counts of a row")]
fn n(v: u64) -> f64 {
    v as f64
}

impl Rows {
    /// The rows of a command that repairs `rounds` rounds, on a design of `area0` um^2.
    /// `tree_phase`: the command builds trees before the rounds.
    pub(super) fn new(rounds: u32, area0: f64, tree_phase: bool) -> Self {
        Self {
            on: true,
            tree_phase,
            rounds,
            area0,
            ..Self::default()
        }
    }

    /// True once the first row is out.
    pub(super) fn started(&self) -> bool {
        self.shown.is_some()
    }

    /// True when a step waits for its check.
    pub(super) fn waits(&self) -> bool {
        self.pending.is_some()
    }

    /// The violations of the check before any edit (the check of the stale trees).
    pub(super) fn before(&mut self, drv: u64) {
        self.before = Some(drv);
    }

    /// True when the command has rows.
    pub(super) fn is_on(&self) -> bool {
        self.on
    }

    /// `trees` stale trees were taken out and the area of the design is now `area` um^2.
    pub(super) fn removal(&mut self, trees: u64, area: f64) {
        self.removed += trees;
        self.added += area - self.area0;
    }

    /// A net of the tree phase got a tree; `nets` are its design nets.
    pub(super) fn tree_net(&mut self, nets: Vec<NetId>) {
        if self.on {
            self.tree_nets.push(nets);
        }
    }

    fn put(&mut self, live: &Live, k: &Kept, drv: u64, fixed: u64, area: f64, detail: bool) {
        // `+ 0.0` turns -0.0 into 0.0.
        let area = area + 0.0;
        let mut values = vec![n(fixed), n(k.buffers), n(drv), area];
        values.extend(k.moves.iter().map(|&m| n(m)));
        live.row(kind(), k.iter, Some(self.limit), &values);
        if detail {
            let bars: Vec<f64> = k.moves.iter().map(|&m| n(m)).collect();
            live.detail(kind(), k.iter, None, &bars);
        }
        self.shown = Some(Shown {
            drv,
            area,
            iter: k.iter,
            fixed,
            buffers: k.buffers,
            moves: k.moves,
        });
    }

    fn step(iter: u32, moves: [u64; MOVES], buffers: u64, nets: Vec<Vec<NetId>>) -> Kept {
        Kept {
            iter,
            buffers,
            moves,
            nets,
        }
    }

    /// Iteration 0, with the violations of the first check (`drv`, those before any edit when
    /// the check of the stale trees gave them) and the area before the first edit. When the
    /// stale trees were taken out and the command has no tree phase, they are step 1.
    pub(super) fn start(&mut self, live: &Live, drv: u64) {
        if !self.on {
            return;
        }
        if !self.tree_phase && self.removed > 0 {
            self.trees_done(0, 0.0);
        }
        // Step 1 exists only when the stale removal or the tree phase made a move.
        self.offset = u32::from(self.pending.is_some());
        self.limit = self.rounds + self.offset;
        let zero = Self::step(0, [0; MOVES], 0, Vec::new());
        // The area before the first edit: the kept steps so far are not in it.
        let area = self.area0;
        self.put(live, &zero, self.before.unwrap_or(drv), 0, area, true);
    }

    /// Step 1, once the stale trees are out and the trees of the tree phase are in: `buffers`
    /// buffers and `area` um^2 of cells.
    pub(super) fn trees_done(&mut self, buffers: u64, area: f64) {
        if !self.on {
            return;
        }
        let nets = std::mem::take(&mut self.tree_nets);
        if nets.is_empty() && self.removed == 0 && buffers == 0 {
            return;
        }
        self.added += area;
        let moves = [0, 0, 0, nets.len() as u64, self.removed];
        self.pending = Some(Self::step(1, moves, buffers, nets));
    }

    /// Round `round` committed `moves` (resize, buffer, port), `buffers` buffers and `area` um^2
    /// of cells (negative for smaller cells) on `nets`; its row waits for the check after it.
    pub(super) fn kept(
        &mut self,
        round: u32,
        moves: [u64; 3],
        buffers: u64,
        area: f64,
        nets: Vec<Vec<NetId>>,
    ) {
        self.added += area;
        let all = [moves[0], moves[1], moves[2], 0, 0];
        self.pending = Some(Self::step(round + self.offset, all, buffers, nets));
    }

    /// The check after the last kept step gave `drv` violations, on the design nets `left`:
    /// the row of that step.
    pub(super) fn settle(&mut self, live: &Live, drv: u64, left: &BTreeSet<NetId>) {
        if let Some(k) = self.pending.take() {
            let fixed = k
                .nets
                .iter()
                .filter(|g| !g.iter().any(|x| left.contains(x)))
                .count() as u64;
            let area = self.area0 + self.added;
            self.put(live, &k, drv, fixed, area, true);
        }
    }

    /// Says how the loop ended, after the recovery and the placement. `drv` and `end_area`
    /// are the figures at the end (`end_area` `None`: no cell was taken out since the last
    /// step). One more row of the last iteration comes first when they differ from the last
    /// row; it keeps the counts of the step it replaces and has the figures of the end (no
    /// detail: the bars are those of the step).
    pub(super) fn finish(&mut self, live: &Live, stop: Stop, drv: u64, end_area: Option<f64>) {
        let (end, code) = self.ending(stop, drv, end_area);
        if let (Some((iter, area)), Some(s)) = (end, self.shown) {
            let end = Self::step(iter, s.moves, s.buffers, Vec::new());
            self.put(live, &end, drv, s.fixed, area, false);
        }
        live.stop(kind(), code);
    }

    /// The end row (the iteration of the last row, and its area) when the end figures differ
    /// from the last row, and the stop code. A loop that ended clean whose end figures have
    /// violations (the placement or the recovery after it left them) stops with
    /// `late_violations`: the stop follows the figures of the end row.
    fn ending(
        &self,
        stop: Stop,
        drv: u64,
        end_area: Option<f64>,
    ) -> (Option<(u32, f64)>, &'static str) {
        let end = self.shown.and_then(|s| {
            let area = end_area.unwrap_or(self.area0 + self.added);
            (s.drv != drv || (s.area - area).abs() > 1e-6).then_some((s.iter, area))
        });
        let code = match stop {
            Stop::Clean if drv > 0 => "late_violations",
            Stop::Clean => "clean",
            Stop::NoMove => "no_move",
            Stop::RoundLimit => "limit",
        };
        (end, code)
    }

    /// The run failed after the first row: its edits are taken back.
    pub(super) fn fail(&self, live: &Live) {
        if self.started() {
            live.stop(kind(), "failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(drv: u64, iter: u32) -> Rows {
        Rows {
            on: true,
            area0: 100.0,
            shown: Some(Shown {
                drv,
                area: 100.0,
                iter,
                fixed: 0,
                buffers: 0,
                moves: [0; MOVES],
            }),
            ..Rows::default()
        }
    }

    #[test]
    fn violations_after_a_clean_loop_end_on_the_last_iteration_and_say_so() {
        let r = shown(0, 2);
        let (end, code) = r.ending(Stop::Clean, 38, Some(100.0));
        assert_eq!(end, Some((2, 100.0)));
        assert_eq!(code, "late_violations");
    }

    #[test]
    fn a_clean_end_check_keeps_the_clean_stop() {
        let r = shown(0, 2);
        assert_eq!(r.ending(Stop::Clean, 0, None), (None, "clean"));
        let (end, code) = r.ending(Stop::Clean, 0, Some(90.0));
        assert_eq!((end, code), (Some((2, 90.0)), "clean"));
    }

    #[test]
    fn the_other_stops_are_the_loops() {
        let r = shown(5, 1);
        assert_eq!(r.ending(Stop::NoMove, 5, None).1, "no_move");
        assert_eq!(r.ending(Stop::RoundLimit, 6, None).1, "limit");
    }
}
