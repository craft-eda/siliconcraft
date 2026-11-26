//! Routability-driven global placement: cell inflation rounds with a RUDY map.
//!
//! # The method
//!
//! `RePlAce` (TCAD 2019, section V-D, p. 9, Algorithm 5) interrupts the Nesterov loop at a
//! density overflow, measures the routing congestion, inflates the cells of congested tiles,
//! goes back and places again, within a budget of inflated area, until RC is below 1.01 (p. 9;
//! the default of `target_rc` too).
//! The per-pass rule is the superlinear inflation of Eq. 12 (p. 8): the area ratio is the
//! congestion to a power, bounded, and the sides grow by its square root. `gpl` of `OpenROAD`
//! (`nesterovPlace.cpp`, `routeBase.cpp`) implements it as follows, and so do we:
//!
//! 1. The first run goes to the snapshot overflow (0.6) and saves the whole state of the loop
//!    there once: positions, momentum, gradients, penalty factor, step and weights
//!    (`Resume` of the solver). The run goes on to the check overflow (0.3).
//! 2. A pass measures the utilisation of every scored tile, a tile with a movable cell centre
//!    and a blockage below 0.8: RUDY demand over the free track length of all routing layers,
//!    times `rudy_scale` ([`utilisation`]). RC is the mean of ACE(0.5) and
//!    ACE(1), the mean utilisation of the 0.5 and of the 1 percent most utilised tiles
//!    ([`congestion`]; ACE is GLARE, DAC 2012). Below `target_rc` the passes end and the run goes
//!    on from the check as it is.
//! 3. A pass that gains (more than `stall_gain` of the lowest RC so far) records the sizes, the
//!    fillers and the target density in force: they are the placement just measured.
//! 4. The tile ratio is `min((u / min_congestion)^coef, max_ratio)` for `u` at least
//!    `min_congestion`; a cell takes the ratio of the tile of its centre and the ratios of the
//!    passes multiply. The area asked for, `sum a_i prev_i (dr_i - 1)`, is cut by one factor on
//!    `dr - 1` to at most one `budget_passes`th of `budget` times the movable area before the
//!    first pass, and to what is left of the budget (`scaleInflationToBudget`).
//! 5. The cells grow ([`crate::gp::Density::inflate`], the box keeps its centre). The fillers
//!    of the added area are removed from the end of the list ([`crate::gp::Density::set_fillers`]).
//!    When more than one filler of area is left, the target density becomes (cells + remaining
//!    fillers) / whitespace ([`crate::gp::Density::set_target`]).
//! 6. The passes end when the target density is above `max_density`, at `max_rounds`, after
//!    `stall_rounds` passes without a gain, or when the budget is spent. The sizes, fillers and
//!    target density of the best recorded pass come back (the pass inflated last was never
//!    measured). Otherwise the next pass goes back to the snapshot and on to the check.
//! 7. The last run goes from the snapshot to `overflow_stop`.
//!
//! # Our choices
//!
//! - The map is RUDY, as in `gpl` (its default; `-routability_use_grt` is opt-in and ORFS does
//!   not pass it). `gpl` deposits `1.25 / sum(1 / pitch)` of wire width over the tile area and
//!   divides by the tile's unblocked share; ours is the demand in length over the free track
//!   length of the router's `GCell` grid, which is the same quantity, so `rudy_scale` is the 1.25
//!   (`grt::Rudy`, `wire_width_`). The blockage is the share of the nominal track length that
//!   obstructions take ([`RouteMap::with_nominal`]); `gpl` takes it from the router's capacity
//!   reductions, which also hold the layer adjustments.
//! - Tiles are scored and inflated as in `gpl` (`markTilesWithMovableArea`, `ignoreEdgeRatio`
//!   0.8): only those with a movable cell centre and a blockage below [`IGNORE_BLOCKAGE`].
//!   `gpl` can also weight the nets of congested tiles (off by default); we weight no net.
//! - `gpl` rounds the sides to whole units; we keep them real. A removed filler has size 0
//!   instead of leaving the variable list, so the vectors of the snapshot stay valid; it has no
//!   charge and no force.
//! - The ratio is by the tile of the cell centre. Fixed objects and macros are never inflated;
//!   the mixed-size flow does not run passes.
//! - A pass that inflates nothing ends the passes (a run again would give the same state).
//!
//! # Cost, parallelism and memory
//!
//! The map is RUDY (O(pins + tiles), per net chunk, integer sums), the utilisation and the
//! ratios are per tile and per cell (`for_chunks_mut`), the sums are `tree_reduce` and the
//! ranking is the stable parallel sort of `sc-grid`, so the result does not depend on the thread
//! count. The loop over passes is serial: at most `max_rounds` steps, each of a constant number
//! of passes over the cells and tiles, between runs of the (parallel) solver; it is edit-sized
//! next to the iterations. The memory is a constant number of `f64` per object and filler and
//! per tile and does not grow with the passes: the snapshot and the state at the check (the loop
//! state, about 10 vectors of 16 bytes per variable each), the ratios of the pass and of the best
//! pass (8 bytes per object each), transient arrays of 8 to 48 bytes per object while a pass is
//! built, and 8 bytes of utilisation and 16 bytes of ranking per tile. A pass costs the
//! iterations from the snapshot overflow to the check overflow; the last run costs those from the
//! snapshot to the stop.

#![allow(
    clippy::many_single_char_names,
    reason = "the symbols of the model: m, x, y, k, n, u, r"
)]

use std::sync::atomic::{AtomicBool, Ordering};

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_grid::rank::{rank_desc, top_shares};
use sc_grid::tiles::TileGrid;
use sc_kernel::{Env, GRAIN, for_chunks_mut, tree_reduce};

use crate::codes::{ROUTABILITY_ROUNDS, ROUTABILITY_WIRE_RATIO, RUDY_SCALE_NOTE};
use crate::gp::density::Density;
use crate::gp::nesterov::{Descent, Phase, Resume, Solver, descend_with};
use crate::knobs::{GlobalKnobs, RoutabilityKnobs};
use crate::model::PlaceModel;
use crate::rudy::{DEMAND_FRAC_BITS, rudy};
use crate::weights::NetWeigher;

/// The grid of the congestion map and the free track length of each of its tiles.
#[derive(Clone, Debug)]
pub struct RouteMap {
    grid: TileGrid,
    capacity: Vec<i64>,
    nominal: Vec<i64>,
    frac_bits: u32,
    usable: Option<f64>,
}

/// A tile with a blockage at or above this share of its tracks is not scored and not inflated
/// (`gpl` `ignoreEdgeRatio`, `RouteBaseVars`).
pub const IGNORE_BLOCKAGE: f64 = 0.8;

/// The utilisation of a tile that is not scored: no free track, a blockage of
/// [`IGNORE_BLOCKAGE`] or more, or no movable cell centre in it.
pub const NOT_SCORED: f64 = -1.0;

impl RouteMap {
    /// A map over `grid` with `capacity[t]` the free track length of tile `t` over all routing
    /// layers, in DBU with `frac_bits` fractional bits (`CapacityMap::lengths`, `TRACK_FRAC_BITS`
    /// of `sc-grid`).
    ///
    /// # Panics
    /// When `capacity` does not have one entry per tile or `frac_bits` is above 30: both come
    /// from the caller's own grid, never from user input.
    #[must_use]
    pub fn new(grid: TileGrid, capacity: Vec<i64>, frac_bits: u32) -> Self {
        assert_eq!(capacity.len(), grid.len(), "one capacity per tile");
        assert!(frac_bits <= 30, "at most 30 fractional bits");
        let nominal = capacity.clone();
        Self {
            grid,
            capacity,
            nominal,
            frac_bits,
            usable: None,
        }
    }

    /// The same map with the usable capacity of the wire ratio, in DBU, when the caller counts it
    /// differently from the sum of the tile capacities (the global router's capacity model, with
    /// its reserve).
    #[must_use]
    pub fn with_usable_dbu(mut self, usable: f64) -> Self {
        self.usable = Some(usable);
        self
    }

    /// The same map with the track length of each tile before any blockage, `nominal[t]`, in
    /// the units of the capacity. The blockage of a tile is then `1 - capacity / nominal`
    /// (`gpl`: the capacity taken by obstructions over the nominal one, 1 without any).
    ///
    /// # Panics
    /// When `nominal` does not have one entry per tile.
    #[must_use]
    pub fn with_nominal(mut self, nominal: Vec<i64>) -> Self {
        assert_eq!(
            nominal.len(),
            self.grid.len(),
            "one nominal capacity per tile"
        );
        self.nominal = nominal;
        self
    }

    /// The share of the tracks of tile `t` that is blocked, from 0 to 1; 1 for a tile with no
    /// track.
    #[must_use]
    pub fn blockage(&self, t: usize) -> f64 {
        let (n, c) = (self.nominal[t], self.capacity[t]);
        if n <= 0 || c <= 0 {
            return 1.0;
        }
        #[allow(clippy::cast_precision_loss, reason = "a length below 2^53")]
        let b = 1.0 - c as f64 / n as f64;
        b.clamp(0.0, 1.0)
    }

    /// The free track length of all tiles over all routing layers, in DBU: the usable capacity
    /// that a wire ratio divides by.
    #[must_use]
    pub fn usable_dbu(&self) -> f64 {
        if let Some(u) = self.usable {
            return u;
        }
        let total = tree_reduce(
            &self.capacity,
            GRAIN,
            |c| c.iter().map(|&v| i128::from(v)).sum::<i128>(),
            |a, b| a + b,
        )
        .unwrap_or(0);
        #[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
        let t = total as f64;
        t / f64::from(1_u32 << self.frac_bits)
    }

    /// The tile grid.
    #[must_use]
    pub fn grid(&self) -> &TileGrid {
        &self.grid
    }
}

/// The tile of the centre of movable object `i` at the lower-left corner `x`, `y`.
fn centre_tile(m: &PlaceModel, map: &RouteMap, x: f64, y: f64, i: usize) -> usize {
    let [ax, ay] = map.grid.axis();
    let (w, h) = m.objs.size(i, m.objs.orient[i]);
    #[allow(clippy::cast_possible_truncation, reason = "inside the region")]
    let (cx, cy) = (
        (x + f64::from(w) / 2.0) as i64,
        (y + f64::from(h) / 2.0) as i64,
    );
    map.grid.index(
        ax.at(cx.clamp(ax.lo(), ax.hi())),
        ay.at(cy.clamp(ay.lo(), ay.hi())),
    )
}

/// The scaled utilisation of every tile at the lower-left corners `x`, `y`: RUDY demand over
/// the free track length, times `scale`. A tile is scored only when it has a movable cell
/// centre and a blockage below [`IGNORE_BLOCKAGE`] (`gpl` `markTilesWithMovableArea` and
/// `ignoreEdgeRatio`); any other tile is [`NOT_SCORED`].
///
/// # Errors
/// The errors of [`rudy`] (`PLC0904`, `PLC0905`, `PLC0906`).
pub fn utilisation(
    m: &PlaceModel,
    x: &[f64],
    y: &[f64],
    map: &RouteMap,
    scale: f64,
) -> Result<Vec<f64>, Diagnostic> {
    let n = m.objs.len();
    let mut pos = vec![Point { x: 0, y: 0 }; n];
    for_chunks_mut(&mut pos, GRAIN, |start, chunk| {
        for (k, p) in chunk.iter_mut().enumerate() {
            let i = start + k;
            *p = if m.objs.movable[i] {
                #[allow(clippy::cast_possible_truncation, reason = "inside the region")]
                Point {
                    x: x[i].round() as i32,
                    y: y[i].round() as i32,
                }
            } else {
                m.objs.at[i]
            };
        }
    });
    let demand = rudy(m, &pos, &m.objs.orient, &map.grid)?;
    let up = f64::from(1_u32 << map.frac_bits);
    let down = f64::from(1_u32 << DEMAND_FRAC_BITS);
    // The tiles that hold a movable cell centre. Every task only sets flags, so the mask does
    // not depend on the order of the tasks.
    let held: Vec<AtomicBool> = (0..map.grid.len())
        .map(|_| AtomicBool::new(false))
        .collect();
    let mut idx = vec![0_u8; n];
    for_chunks_mut(&mut idx, GRAIN, |start, chunk| {
        for (k, _) in chunk.iter_mut().enumerate() {
            let i = start + k;
            if m.objs.movable[i] {
                held[centre_tile(m, map, x[i], y[i], i)].store(true, Ordering::Relaxed);
            }
        }
    });
    let mut util = vec![NOT_SCORED; map.grid.len()];
    for_chunks_mut(&mut util, GRAIN, |start, chunk| {
        for (k, u) in chunk.iter_mut().enumerate() {
            let t = start + k;
            if map.capacity[t] > 0
                && map.blockage(t) < IGNORE_BLOCKAGE
                && held[t].load(Ordering::Relaxed)
            {
                #[allow(clippy::cast_precision_loss, reason = "a length below 2^53")]
                let (d, c) = (demand.demand[t] as f64, map.capacity[t] as f64);
                *u = scale * (d * up) / (c * down);
            }
        }
    });
    Ok(util)
}

/// The congestion measure RC: the mean of ACE(0.5) and ACE(1), the mean utilisation of the 0.5
/// and of the 1 percent most utilised tiles with a free track (the weights 1, 1, 0, 0 of the
/// open implementation of `RePlAce`; the shares are those of GLARE, DAC 2012), over the scored
/// tiles ([`NOT_SCORED`] ones are left out). 0 without scored tiles.
#[must_use]
pub fn congestion(util: &[f64], map: &RouteMap) -> f64 {
    let mut ranked: Vec<(f64, usize)> = vec![(0.0, 0); util.len()];
    for_chunks_mut(&mut ranked, GRAIN, |start, chunk| {
        for (k, r) in chunk.iter_mut().enumerate() {
            let t = start + k;
            // A tile that is not scored ranks last.
            *r = (
                if map.capacity[t] > 0 {
                    util[t]
                } else {
                    NOT_SCORED
                },
                t,
            );
        }
    });
    let live = tree_reduce(
        &ranked,
        GRAIN,
        |c| c.iter().filter(|v| v.0 >= 0.0).count(),
        |a, b| a + b,
    )
    .unwrap_or(0);
    rank_desc(&mut ranked);
    let top = top_shares(&ranked[..live]);
    f64::midpoint(top[0].mean, top[1].mean)
}

/// A placement and the utilisation measured on it. The ratios of a round are looked up at the
/// positions the map was measured on, never at other ones.
#[derive(Clone, Debug)]
pub struct Measured {
    x: Vec<f64>,
    y: Vec<f64>,
    util: Vec<f64>,
}

impl Measured {
    /// Measures the utilisation ([`utilisation`]) of the lower-left corners `x`, `y` and keeps
    /// them.
    ///
    /// # Errors
    /// The errors of [`utilisation`].
    pub fn take(
        m: &PlaceModel,
        x: &[f64],
        y: &[f64],
        map: &RouteMap,
        scale: f64,
    ) -> Result<Self, Diagnostic> {
        Ok(Self {
            x: x.to_vec(),
            y: y.to_vec(),
            util: utilisation(m, x, y, map, scale)?,
        })
    }

    /// The congestion measure RC of the map ([`congestion`]).
    #[must_use]
    pub fn rc(&self, map: &RouteMap) -> f64 {
        congestion(&self.util, map)
    }

    /// The area ratios of the next pass ([`next_ratios`]) with the cells at the positions the
    /// map was measured on.
    #[must_use]
    pub fn ratios(
        &self,
        m: &PlaceModel,
        map: &RouteMap,
        prev: &[f64],
        k: &RoutabilityKnobs,
        allowed: f64,
        base: Option<&Density>,
    ) -> (Vec<f64>, Rationed) {
        next_ratios(
            m,
            (&self.x, &self.y),
            &self.util,
            map,
            prev,
            k,
            allowed,
            base,
        )
    }
}

/// What one pass of inflation asked for and got.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rationed {
    /// The area the rule asked for, `sum a_i (dr_i - 1)` over the movable cells.
    pub wanted: f64,
    /// The area added, after rationing.
    pub added: f64,
    /// The factor on the excess of every ratio of the pass, at most 1.
    pub scale: f64,
    /// The largest accumulated area ratio.
    pub max: f64,
}

/// The accumulated area ratios after one more pass: `prev` times `1 + s (dr - 1)`, where `dr`
/// is `min((u / min_congestion)^coef, max_ratio)` for the utilisation `u` of the tile of the
/// centre of the cell (a cell with `u` below `min_congestion` has `dr` 1) and `s` is one factor
/// so that the area added in this pass, `sum a_i prev_i (dr_i - 1)` with `a_i` the base area, is
/// at most `allowed` (`gpl`, `scaleInflationToBudget`). The cells are at the lower-left corners
/// `x`, `y`. Returns the ratios, one per object, and what the rationing did.
#[must_use]
#[allow(clippy::too_many_arguments, reason = "the arguments of one rule")]
pub fn next_ratios(
    m: &PlaceModel,
    (x, y): (&[f64], &[f64]),
    util: &[f64],
    map: &RouteMap,
    prev: &[f64],
    k: &RoutabilityKnobs,
    allowed: f64,
    base: Option<&Density>,
) -> (Vec<f64>, Rationed) {
    let n = m.objs.len();
    let mut dr = vec![1.0; n];
    for_chunks_mut(&mut dr, GRAIN, |start, chunk| {
        for (j, r) in chunk.iter_mut().enumerate() {
            let i = start + j;
            if !m.objs.movable[i] {
                continue;
            }
            let t = centre_tile(m, map, x[i], y[i], i);
            let u = util[t];
            if u >= k.min_congestion {
                *r = libm::pow(u / k.min_congestion, k.coef).min(k.max_ratio);
            }
        }
    });
    let mut extra = vec![0.0; n];
    for_chunks_mut(&mut extra, GRAIN, |start, chunk| {
        for (j, e) in chunk.iter_mut().enumerate() {
            let i = start + j;
            if m.objs.movable[i] && dr[i] > 1.0 {
                let (w, h) = if let Some(d) = base {
                    d.base_size(i)
                } else {
                    let (w, h) = m.objs.size(i, m.objs.orient[i]);
                    (f64::from(w), f64::from(h))
                };
                *e = w * h * prev[i] * (dr[i] - 1.0);
            }
        }
    });
    let wanted = tree_reduce(&extra, GRAIN, |c| c.iter().sum::<f64>(), |a, b| a + b).unwrap_or(0.0);
    let scale = if wanted > allowed {
        (allowed / wanted).max(0.0)
    } else {
        1.0
    };
    let mut ratio = vec![1.0; n];
    for_chunks_mut(&mut ratio, GRAIN, |start, chunk| {
        for (j, r) in chunk.iter_mut().enumerate() {
            let i = start + j;
            *r = prev[i] * (1.0 + scale * (dr[i] - 1.0));
        }
    });
    let max = tree_reduce(
        &ratio,
        GRAIN,
        |c| c.iter().copied().fold(1.0, f64::max),
        f64::max,
    )
    .unwrap_or(1.0);
    (
        ratio,
        Rationed {
            wanted,
            added: wanted * scale,
            scale,
            max,
        },
    )
}

/// Why the passes ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// RC fell below `target_rc`.
    Target,
    /// `max_rounds` passes were run.
    MaxPasses,
    /// `stall_rounds` passes in a row gained less than `stall_gain`.
    Stall,
    /// The passes added the whole budget.
    Budget,
    /// The target density rose above `max_density`.
    MaxDensity,
    /// No cell is in a tile at or above `min_congestion`.
    Nothing,
    /// The iteration limit or the work budget.
    MaxIters,
}

impl Stop {
    fn name(self) -> &'static str {
        match self {
            Self::Target => "target",
            Self::MaxPasses => "max_rounds",
            Self::Stall => "stall",
            Self::Budget => "budget",
            Self::MaxDensity => "max_density",
            Self::Nothing => "nothing to inflate",
            Self::MaxIters => "max_iters",
        }
    }
}

/// The run: the iterations of all descents, in order. A descent that goes on from a snapshot
/// counts only the iterations it ran.
struct Tally {
    total: usize,
    backtracks: Vec<u32>,
    first_hit: usize,
    hit_count: usize,
}

impl Tally {
    /// Adds a descent that started from a [`Resume`] at iteration `from` (0 for a fresh start).
    fn add(&mut self, d: &Descent, from: usize) {
        if d.hits > 0 && self.hit_count == 0 {
            self.first_hit = self.total + d.first_hit.saturating_sub(from);
        }
        self.hit_count += d.hits;
        self.total += d.iters.saturating_sub(from);
        self.backtracks.extend_from_slice(&d.backtracks);
    }
}

/// The sizes of the pass with the lowest RC so far, which the run goes back to when the passes
/// end without reaching the target.
struct Best {
    pass: usize,
    rc: f64,
    ratios: Vec<f64>,
    target: f64,
    fillers: usize,
    spent: f64,
}

/// What the passes did, for the note.
struct Summary {
    passes: usize,
    kept: usize,
    rc_first: f64,
    rc_kept: f64,
    spent: f64,
    target: f64,
    stop: Stop,
    /// RC of each pass, the first first.
    rcs: Vec<f64>,
    /// The HPWL in DBU of the positions each pass measured, the first first.
    wires: Vec<f64>,
}

/// Runs global placement of a plain design with the inflation passes of `gpl`. See the module
/// docs. On return the solver holds the positions at `overflow_stop` (or where a limit stopped
/// the run).
///
/// # Errors
/// The errors of [`crate::gp::global`] and those of [`utilisation`].
#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "one serial loop over the passes, read top to bottom as the module docs list it; counts far below 2^53"
)]
pub(crate) fn run(
    s: &mut Solver<'_>,
    m: &PlaceModel,
    map: &RouteMap,
    base: &Phase<'_>,
    weigher: &mut Option<&mut dyn NetWeigher>,
    knobs: &GlobalKnobs,
    env: &mut Env,
) -> Result<(Descent, usize), Diagnostic> {
    let k = &knobs.routability;
    k.check()?;
    let n = m.objs.len();
    let mut tally = Tally {
        total: 0,
        backtracks: Vec::new(),
        first_hit: 0,
        hit_count: 0,
    };
    // One descent: from the start or from a snapshot, to `stop`, pausing at `pause`.
    let go = |s: &mut Solver<'_>,
              weigher: &mut Option<&mut dyn NetWeigher>,
              pause: Option<f64>,
              from: Option<Resume>,
              tally: &mut Tally,
              env: &mut Env|
     -> Result<(Descent, Option<Resume>), Diagnostic> {
        let at = from.as_ref().map_or(0, Resume::iters);
        let fresh = from.is_none() && tally.total == 0;
        let iter_base = tally.total.saturating_sub(at);
        let phase = Phase {
            stop: knobs.overflow_stop,
            max_iters: at + base.max_iters.saturating_sub(tally.total),
            lambda: None,
            buffer: 0,
            prefix: base.prefix,
            per_iter: base.per_iter,
            iter_base,
            rows: base.rows.map(|r| r.rebased(iter_base, fresh)),
        };
        let _p = env.live.phase("global");
        let (d, r) = descend_with(s, &phase, pause, from, weigher, knobs, env)?;
        tally.add(&d, at);
        Ok((d, r))
    };
    let mut summary = Summary {
        passes: 0,
        kept: 0,
        rc_first: 0.0,
        rc_kept: 0.0,
        spent: 0.0,
        target: s.density.target(),
        stop: Stop::MaxIters,
        rcs: Vec::new(),
        wires: Vec::new(),
    };
    // The first descent saves the whole loop state at the snapshot overflow, the next goes on
    // from it to the check overflow.
    let (mut last, snap) = go(s, weigher, Some(k.snapshot_overflow), None, &mut tally, env)?;
    let mut paused = None;
    let snap = if let Some(snap) = snap {
        let (d, check) = go(
            s,
            weigher,
            Some(k.check_overflow),
            Some(snap.clone()),
            &mut tally,
            env,
        )?;
        last = d;
        paused = check;
        Some(snap)
    } else {
        None
    };
    // A run that ended before the check overflow has nothing to measure.
    let reached = paused.is_some();
    if let (Some(snap), Some(mut state)) = (snap, paused) {
        env.emit(Diagnostic::new(
            RUDY_SCALE_NOTE,
            format!(
                "routability-driven placement reads RUDY utilisation times rudy_scale {} (design page global-placement)",
                k.rudy_scale
            ),
        ));
        let base_area = s.density.base_area();
        let budget = k.budget * base_area;
        let per_pass = budget / k.budget_passes as f64;
        let ws = s.density.whitespace();
        let filler_area = s.density.filler_area_one();
        let (plan_fillers, _) = s.density.fillers();
        let mut live = plan_fillers;
        let mut prev = vec![1.0; n];
        let mut spent = 0.0;
        let mut best: Option<Best> = None;
        let mut no_gain = 0;
        let onward: Option<Resume>;
        let mut refresh_onward = false;
        loop {
            summary.passes += 1;
            let pass = summary.passes;
            let measured = Measured::take(m, &s.st.x, &s.st.y, map, k.rudy_scale)?;
            let rc = measured.rc(map);
            env.events.metric(
                Some(u32::try_from(pass).unwrap_or(u32::MAX)),
                "place.routability.rc",
                rc,
            );
            summary.rcs.push(rc);
            summary.wires.push(s.hpwl());
            if pass == 1 {
                summary.rc_first = rc;
            }
            if rc < k.target_rc {
                // Target reached: the run goes on from the state it is in.
                summary.stop = Stop::Target;
                summary.kept = pass;
                summary.rc_kept = rc;
                summary.spent = spent;
                summary.target = s.density.target();
                onward = Some(state);
                break;
            }
            // The sizes of the placement just measured, kept when RC gained.
            if best
                .as_ref()
                .is_none_or(|b| (b.rc - rc) > b.rc * k.stall_gain)
            {
                best = Some(Best {
                    pass,
                    rc,
                    ratios: prev.clone(),
                    target: s.density.target(),
                    fillers: live,
                    spent,
                });
                no_gain = 0;
            } else {
                no_gain += 1;
            }
            let allowed = per_pass.min(budget - spent);
            let (ratios, r) = measured.ratios(m, map, &prev, k, allowed, Some(&s.density));
            let ended;
            let mut keep_state = false;
            if r.wanted <= 0.0 {
                // Nothing to inflate: the sizes stay and a run again would give the same state.
                ended = Some(Stop::Nothing);
                keep_state = best.as_ref().is_some_and(|b| b.pass == pass);
            } else {
                let spent_all = budget * (1.0 - 1e-9);
                let budget_spent = if r.wanted <= allowed {
                    spent + r.wanted >= spent_all
                } else {
                    spent + allowed >= spent_all
                };
                spent += r.added;
                s.density.inflate(m, &ratios);
                prev = ratios;
                // The fillers of the added area go first; the area they do not cover raises the
                // target density to what cells and fillers fill of the whitespace.
                let removed = if filler_area > 0.0 {
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "a non-negative count, bounded by the fillers"
                    )]
                    let c = (r.added / filler_area).floor() as usize;
                    c.min(live)
                } else {
                    0
                };
                live -= removed;
                s.density.set_fillers(live);
                if r.added - removed as f64 * filler_area > filler_area {
                    let t = (s.density.movable_area() + filler_area * live as f64) / ws;
                    s.density.set_target(m, t);
                }
                ended = if s.density.target() > k.max_density {
                    Some(Stop::MaxDensity)
                } else if pass >= k.max_rounds {
                    Some(Stop::MaxPasses)
                } else if no_gain >= k.stall_rounds {
                    Some(Stop::Stall)
                } else if budget_spent {
                    Some(Stop::Budget)
                } else {
                    None
                };
            }
            if let Some(why) = ended {
                summary.stop = why;
                // Back to the sizes of the best measured pass.
                let b = best.as_ref();
                if !keep_state && let Some(b) = b {
                    s.density.inflate(m, &b.ratios);
                    s.density.set_fillers(b.fillers);
                    if (s.density.target() - b.target).abs() > 0.0 {
                        s.density.set_target(m, b.target);
                    }
                    s.resize();
                }
                if let Some(b) = b {
                    summary.kept = b.pass;
                    summary.rc_kept = b.rc;
                    summary.spent = b.spent;
                    summary.target = b.target;
                }
                refresh_onward = !keep_state;
                onward = Some(if keep_state { state } else { snap.clone() });
                break;
            }
            s.resize();
            let mut from = snap.clone();
            s.refresh(&mut from, knobs)?;
            let (d, next) = go(
                s,
                weigher,
                Some(k.check_overflow),
                Some(from),
                &mut tally,
                env,
            )?;
            last = d;
            if let Some(st) = next {
                state = st;
            } else {
                summary.stop = Stop::MaxIters;
                onward = None;
                break;
            }
        }
        if let Some(mut from) = onward {
            if refresh_onward {
                s.refresh(&mut from, knobs)?;
            }
            let (d, _) = go(s, weigher, None, Some(from), &mut tally, env)?;
            last = d;
        }
    }
    if reached {
        env.emit(Diagnostic::new(
            ROUTABILITY_ROUNDS,
            format!(
                "{} inflation passes, pass {} kept, RC {:.3} to {:.3}, added area {:.2} percent of the movable area, target density {:.4}, ended at {}; RC by pass {}",
                summary.passes,
                summary.kept,
                summary.rc_first,
                summary.rc_kept,
                if s.density.base_area() > 0.0 {
                    100.0 * summary.spent / s.density.base_area()
                } else {
                    0.0
                },
                summary.target,
                summary.stop.name(),
                summary
                    .rcs
                    .iter()
                    .map(|v| format!("{v:.3}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        ));
        let usable = map.usable_dbu();
        let dbu = f64::from(m.dbu_per_um);
        env.emit(Diagnostic::new(
            ROUTABILITY_WIRE_RATIO,
            format!(
                "wire ratio (HPWL over usable capacity of {:.0} um) by pass {}",
                usable / dbu,
                summary
                    .wires
                    .iter()
                    .map(|w| if usable > 0.0 {
                        format!("{:.4}", w / usable)
                    } else {
                        "n/a".to_owned()
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        ));
    } else {
        env.emit(Diagnostic::new(
            ROUTABILITY_ROUNDS,
            format!(
                "no inflation passes: the run ended at overflow {:.3} without reaching the check overflow {}",
                last.tau, k.check_overflow
            ),
        ));
    }
    let out = Descent {
        iters: tally.total,
        tau: last.tau,
        backtracks: std::mem::take(&mut tally.backtracks),
        lambda: last.lambda,
        hits: tally.hit_count,
        first_hit: tally.first_hit,
        step: last.step,
    };
    Ok((out, summary.passes))
}
