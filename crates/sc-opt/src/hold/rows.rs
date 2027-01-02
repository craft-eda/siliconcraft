//! The rows of a repair loop on the live channel (`timing_repair.iter`,
//! `timing_repair.hold_iter`).

use craft_api::live::Live;
use craft_api::progress::Kind;

/// The values of one row of a repair loop.
#[derive(Clone, Copy)]
pub struct Round<'a> {
    /// The moves kept by the round.
    pub accepted: usize,
    /// The moves of the round that was undone.
    pub rejected: usize,
    /// The worst slack in ps after the round.
    pub wns_ps: Option<f64>,
    /// The total slack in ps after the round.
    pub tns_ps: f64,
    /// The endpoints below the goal after the round.
    pub violators: u64,
    /// The cell area added by the kept moves so far in um^2.
    pub area_added_um2: f64,
    /// The moves of the round by kind (the group of the kind).
    pub moves: &'a [usize],
}

/// The rows of a repair loop (`timing_repair.iter`, `timing_repair.hold_iter`), from the serial
/// round loop of the command in program order: the start as iteration 0, one row and one
/// histogram per round, and the stop. A row shows the figures after the round (the figures
/// before it when the round was undone or made no move). The cost of a row is the bin edges
/// (`bins_of`), not the endpoints. The stop comes after the placement of the changed cells; when
/// that changed the figures, one more row with the final figures and the iteration of the last
/// round comes before it (no detail: the histogram is that of the round).
pub struct Rows {
    kind: &'static Kind,
    /// The iteration limit shown with the row.
    limit: u32,
    /// The cell area of the design at the start in um^2, read when the first round is made.
    pub area0: f64,
    /// The bins of the slack of the committed design.
    pub bins: [f64; 5],
    /// The last row sent: the figures after its round and the counts of its round.
    shown: Option<Shown>,
}

/// The last row of a loop: the figures (worst slack, total, violators, area), the iteration
/// and the counts of the round of that iteration.
struct Shown {
    figures: [f64; 4],
    iter: u32,
    accepted: usize,
    rejected: usize,
    moves: Vec<usize>,
}

impl Rows {
    #[must_use]
    pub fn new(kind: &'static Kind, limit: u32) -> Self {
        Self {
            kind,
            limit,
            area0: 0.0,
            bins: [0.0; 5],
            shown: None,
        }
    }

    /// Emits the values of `r` as the row of `iter`, with the histogram when `detail`.
    fn put(&mut self, live: &Live, iter: u32, r: &Round<'_>, detail: bool) {
        #[allow(clippy::cast_precision_loss, reason = "counts of a row")]
        let n = |v: usize| v as f64;
        #[allow(clippy::cast_precision_loss, reason = "a count")]
        let violators = r.violators as f64;
        let area = self.area0 + r.area_added_um2;
        let wns = r.wns_ps.unwrap_or(0.0) + 0.0;
        let tns = r.tns_ps + 0.0;
        let mut values = vec![n(r.accepted), n(r.rejected), wns, tns, violators, area];
        values.extend(r.moves.iter().map(|&m| n(m)));
        live.row(self.kind, iter, Some(self.limit), &values);
        if detail {
            live.detail(self.kind, iter, None, &self.bins);
        }
        self.shown = Some(Shown {
            figures: [wns, tns, violators, area],
            iter,
            accepted: r.accepted,
            rejected: r.rejected,
            moves: r.moves.to_vec(),
        });
    }

    /// Emits the row of round `iter` (0 is the start) and its histogram.
    pub fn row(&mut self, live: &Live, iter: u32, r: &Round<'_>) {
        self.put(live, iter, r, true);
    }

    /// Says how the loop stopped (`code` is a stop of the kind), after the figures of the end:
    /// `end` has the figures and the area of the command at its end. One more row of the last
    /// iteration comes first when they are not those of the last row; it keeps the counts of
    /// the round it replaces and has the figures of the end. A loop that sent no row sends no
    /// stop.
    pub fn finish(&mut self, live: &Live, code: &'static str, end: &Round<'_>) {
        if let Some(Shown {
            figures: shown,
            iter,
            accepted,
            rejected,
            moves,
        }) = self.shown.take()
        {
            let last = Round {
                accepted,
                rejected,
                moves: &moves,
                ..*end
            };
            let now = [
                last.wns_ps.unwrap_or(0.0) + 0.0,
                last.tns_ps + 0.0,
                #[allow(clippy::cast_precision_loss, reason = "a count")]
                {
                    last.violators as f64
                },
                self.area0 + last.area_added_um2,
            ];
            let same = now[..3] == shown[..3] && (now[3] - shown[3]).abs() <= 1e-6;
            if !same {
                self.put(live, iter, &last, false);
            }
            live.stop(self.kind, code);
        }
    }
}
