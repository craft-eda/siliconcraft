//! The rows of global placement (`place.global.iter`), from the serial point of an iteration.
//!
//! A row is sent after the iteration it describes, in program order, from the figures the
//! iteration already has: the overflow of its last charge, the exact HPWL that the penalty
//! schedule needs, the penalty factor and the accepted steplength. A row costs no sweep of the
//! design. The start (iteration 0: the overflow, wirelength and penalty factor before anything
//! moves, with the first reference step of `z_step`) is the first row of the first descent.
//!
//! A [`RowTrack`] lives for one run (plain, routability rounds or mixed size) and tells the
//! entry point whether any row was sent, so that a run that failed after its first row says
//! so, and a run that never reached the loop sends no stop.

use std::cell::Cell;

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_api::progress::{Kind, place_global_iter};

use crate::codes::NON_FINITE_STATE;

/// What a run has told the view so far.
#[derive(Default)]
pub(crate) struct RowTrack {
    /// Whether the run sends rows at all: only the `place.global` command asks for them.
    on: bool,
    started: Cell<bool>,
    stopped: Cell<bool>,
    /// The iteration, limit and target of the last row sent.
    last: Cell<Option<(u32, u32, f64)>>,
}

/// The rows of one descent: the iteration of the run that its iteration 0 has, and whether it
/// sends the start row.
#[derive(Clone, Copy)]
pub(crate) struct RowPlan<'p> {
    track: &'p RowTrack,
    base: usize,
    start: bool,
}

/// The figures of a row.
pub(crate) struct Figures {
    /// The density overflow.
    pub(crate) overflow: f64,
    /// The exact wirelength, in DBU.
    pub(crate) hpwl_dbu: f64,
    /// The penalty factor of the density term.
    pub(crate) lambda: f64,
    /// The steplength.
    pub(crate) step: f64,
}

fn kind() -> &'static Kind {
    place_global_iter()
}

fn saturate(v: usize) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

fn send(live: &Live, (it, limit, target): (u32, u32, f64), dbu_per_um: u32, f: &Figures) {
    let hpwl_um = f.hpwl_dbu / f64::from(dbu_per_um.max(1));
    live.row_target(
        kind(),
        it,
        Some(limit),
        Some(target),
        &[f.overflow, hpwl_um, f.lambda, f.step],
    );
}

impl RowTrack {
    /// A track that sends rows and stops when `on`, and nothing otherwise.
    pub(crate) fn new(on: bool) -> Self {
        Self {
            on,
            ..Self::default()
        }
    }

    /// The plan of a descent whose iteration `k` is iteration `base + k` of the run; `start`:
    /// it sends the row of iteration 0.
    pub(crate) fn plan(&self, base: usize, start: bool) -> RowPlan<'_> {
        RowPlan {
            track: self,
            base,
            start,
        }
    }

    /// Says how the loop ended: `code` is a stop of the kind. Nothing is sent when no row was.
    pub(crate) fn stop(&self, live: &Live, code: &'static str) {
        if self.on && self.started.get() && !self.stopped.get() {
            self.stopped.set(true);
            live.stop(kind(), code);
        }
    }

    /// The loop ended at `tau` against `stop`: at the target, at the work budget when
    /// `budget_cut`, else at the iteration limit.
    pub(crate) fn finish(&self, live: &Live, tau: f64, stop: f64, budget_cut: bool) {
        let code = if tau <= stop {
            "overflow"
        } else if budget_cut {
            "budget"
        } else {
            "limit"
        };
        self.stop(live, code);
    }

    /// The run ended in the error `e`: a state that is not finite is `diverged`, any other
    /// error (a cancel, a budget of the job, a bad weight) is `failed`.
    pub(crate) fn fail(&self, live: &Live, e: &Diagnostic) {
        let code = if *e.code() == NON_FINITE_STATE {
            "diverged"
        } else {
            "failed"
        };
        self.stop(live, code);
    }
}

impl RowPlan<'_> {
    /// The same plan for a descent that starts at iteration `base` of the run.
    pub(crate) fn rebased(self, base: usize, start: bool) -> Self {
        Self {
            base,
            start,
            ..self
        }
    }

    /// Whether the descent sends the row of iteration 0.
    pub(crate) fn starts(&self) -> bool {
        self.start
    }

    /// The row of iteration `k` of the descent (0 is the start). `max_iters` is the iteration
    /// limit of the descent and `target` the overflow it stops at; `dbu_per_um` turns the
    /// wirelength into um.
    pub(crate) fn row(
        &self,
        live: &Live,
        k: usize,
        max_iters: usize,
        target: f64,
        dbu_per_um: u32,
        f: &Figures,
    ) {
        if !self.track.on {
            return;
        }
        self.track.started.set(true);
        let it = saturate(self.base.saturating_add(k));
        let limit = saturate(self.base.saturating_add(max_iters));
        self.track.last.set(Some((it, limit, target)));
        send(live, (it, limit, target), dbu_per_um, f);
    }

    /// One more row with the figures `f` at the iteration, limit and target of the last row
    /// sent: the figures of the placement the run keeps when it is not that of its last
    /// iteration. The view keeps the later of two rows of one iteration.
    pub(crate) fn repeat(&self, live: &Live, dbu_per_um: u32, f: &Figures) {
        if !self.track.on {
            return;
        }
        if let Some(at) = self.track.last.get() {
            send(live, at, dbu_per_um, f);
        }
    }
}
