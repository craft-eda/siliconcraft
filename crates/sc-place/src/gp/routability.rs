//! Routability-driven global placement: cell inflation rounds with a RUDY map.
//!
//! # The method
//!
//! `RePlAce` (TCAD 2019, section V-D, p. 9, Algorithm 5) interrupts the Nesterov loop at a
//! density overflow, measures the routing congestion, inflates the cells of congested tiles,
//! rolls the penalty factor back and places again; it keeps the rounds within a budget of 10
//! percent of the whitespace (p. 9, Algorithm 4, p. 8), runs at most 10 of them and ends when
//! RC is below 1.01 (p. 9). The per-round rule is the superlinear inflation of Eq. 12 (p. 8):
//! the area ratio is the congestion to a power, bounded, and the sides grow by its square root.
//!
//! Our rounds, in order:
//!
//! 1. Run to the check overflow (`check_overflow`) and save the positions and the penalty
//!    factor (the snapshot). Measure the utilisation of every tile: RUDY demand over the free
//!    track length of all routing layers, times `rudy_scale` ([`utilisation`]). RC is the mean
//!    of ACE(0.5) and ACE(1), the mean utilisation of the 0.5 and of the 1 percent most
//!    utilised tiles ([`congestion`]; ACE is GLARE, DAC 2012). This is round 0. At or below
//!    `target_rc` no cell is inflated and the run goes on as a plain one.
//! 2. A round: every movable cell takes the area ratio `min((u / min_congestion)^coef,
//!    max_ratio)` of the tile of its centre when `u` is at least `min_congestion`, and the ratios
//!    of the rounds before multiply (`ratio_t = ratio_{t-1} dr_t`, bounded by `max_ratio`), so a
//!    cell that stays in a hot tile keeps growing. The added area `sum a_i (ratio_i - 1)` is
//!    rationed with one factor `s` so it is at most [`crate::gp::Density::room`] (the budget; `RePlAce`
//!    Algorithm 4 in effect: the same ratios scaled until the total fits; ours scales the excess
//!    `ratio - 1` of every cell by one factor instead of dividing the ratios by the least
//!    congested tile's). The cells grow ([`crate::gp::Density::inflate`]), the fillers shrink by the added
//!    area, the snapshot is restored and the solver runs to `overflow_stop` with the inflated
//!    sizes. RC is measured on that placement; the map of the next round is that placement's.
//! 3. The rounds end at `target_rc`, `max_rounds`, when `stall_rounds` rounds in a row gained
//!    less than `stall_gain` of the best RC, when there is no room before the first round (the
//!    room is bounded by the true areas, so it does not change between rounds), when no cell has
//!    a ratio above one or at the iteration limit.
//! 4. A round is a candidate only when it reached `overflow_stop`. The placement of the
//!    candidate with the lowest RC (the earliest on a tie) is the result. Without a candidate
//!    (a round cut off by the iteration or work budget, or RC not a number) the plain sizes
//!    come back and the paused run resumes as a plain one.
//!
//! Round 0 is measured at the check overflow, the rounds at the stop, so round 0 is not a
//! candidate: a round is kept for being the best inflated one. `RePlAce` rolls the penalty factor
//! back by 100 iterations after an inflation and measures again at the next check; `gpl` restarts
//! from a snapshot of positions and penalty factor taken at overflow 0.6. We measured both
//! ways on ibex.minimal and ibex.full (sky130, design page `global-placement`): inflating at
//! the check overflow and measuring again at the same overflow shows no change (the cells have
//! not moved yet), and a snapshot at 0.6 makes every round redo 50 iterations more. The
//! snapshot at the check overflow makes a round cost the iterations from the check to the stop,
//! about half a plain run.
//!
//! # Our choices
//!
//! - The map is RUDY on one grid (the router's `GCell`, passed in), not a router's: the rank
//!   correlation with the router on ibex.full is 0.76 against 0.83 for the estimate, and RUDY
//!   reads low, so `rudy_scale` is a calibration of ours (measured, noted by `PLC0411` on every
//!   run).
//! - The ratio is by the tile of the cell centre, not the mean over the tiles the cell covers.
//! - Fixed objects and macros are never inflated; the mixed-size flow does not run rounds.
//!
//! # Cost, parallelism and memory
//!
//! The map is RUDY (O(pins + tiles), per net chunk, integer sums), the utilisation and the
//! ratios are per tile and per cell (`for_chunks_mut`), the sums are `tree_reduce` and the
//! ranking is the stable parallel sort of `sc-grid`, so the result does not depend on the thread
//! count. The loop over rounds is serial: at most `max_rounds + 2` steps, each of a constant
//! number of passes over the cells and tiles, between runs of the (parallel) solver; it is
//! edit-sized next to the iterations. The memory is a constant number of `f64` per object and
//! filler and per tile, and does not grow with the rounds: the snapshot and the best placement
//! (16 bytes per object and filler each), the positions the map was measured on (16 bytes per
//! object), the ratios (current and previous, 16 bytes per
//! object), the growth in the density model (16 bytes per object), transient arrays of 8 to 48
//! bytes per object while a round is built, and 8 bytes of utilisation and 16 bytes of ranking
//! per tile. A round costs the iterations from the check overflow to the stop overflow.

#![allow(
    clippy::many_single_char_names,
    reason = "the symbols of the model: m, x, y, k, n, u, r"
)]

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_grid::rank::{rank_desc, top_shares};
use sc_grid::tiles::TileGrid;
use sc_kernel::{Env, GRAIN, for_chunks_mut, tree_reduce};

use crate::codes::{ROUTABILITY_ROUNDS, RUDY_SCALE_NOTE};
use crate::gp::density::Density;
use crate::gp::nesterov::{Descent, Phase, Solver, descend, descend_with};
use crate::gp::rows::Figures;
use crate::knobs::{GlobalKnobs, RoutabilityKnobs};
use crate::model::PlaceModel;
use crate::rudy::{DEMAND_FRAC_BITS, rudy};
use crate::weights::NetWeigher;

/// The grid of the congestion map and the free track length of each of its tiles.
#[derive(Clone, Debug)]
pub struct RouteMap {
    grid: TileGrid,
    capacity: Vec<i64>,
    frac_bits: u32,
}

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
        Self {
            grid,
            capacity,
            frac_bits,
        }
    }

    /// The tile grid.
    #[must_use]
    pub fn grid(&self) -> &TileGrid {
        &self.grid
    }
}

/// The scaled utilisation of every tile at the lower-left corners `x`, `y`: RUDY demand over
/// the free track length, times `scale`; 0 for a tile with no free track.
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
    let mut util = vec![0.0; map.grid.len()];
    for_chunks_mut(&mut util, GRAIN, |start, chunk| {
        for (k, u) in chunk.iter_mut().enumerate() {
            let t = start + k;
            if map.capacity[t] > 0 {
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
/// open implementation of `RePlAce`; the shares are those of GLARE, DAC 2012). 0 without tiles
/// with a free track.
#[must_use]
pub fn congestion(util: &[f64], map: &RouteMap) -> f64 {
    let mut ranked: Vec<(f64, usize)> = vec![(0.0, 0); util.len()];
    for_chunks_mut(&mut ranked, GRAIN, |start, chunk| {
        for (k, r) in chunk.iter_mut().enumerate() {
            let t = start + k;
            // A tile with no free track ranks last.
            *r = (if map.capacity[t] > 0 { util[t] } else { -1.0 }, t);
        }
    });
    let live = tree_reduce(
        &map.capacity,
        GRAIN,
        |c| c.iter().filter(|&&v| v > 0).count(),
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

    /// The area ratios of the next round ([`next_ratios`]) with the cells at the positions the
    /// map was measured on.
    #[must_use]
    pub fn ratios(
        &self,
        m: &PlaceModel,
        map: &RouteMap,
        prev: &[f64],
        k: &RoutabilityKnobs,
        room: f64,
        base: Option<&Density>,
    ) -> (Vec<f64>, Rationed) {
        next_ratios_sized(m, (&self.x, &self.y), &self.util, map, prev, k, room, base)
    }
}

/// What one round of inflation did to the area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rationed {
    /// The area added, after rationing.
    pub added: f64,
    /// The factor on the excess of every ratio, at most 1.
    pub scale: f64,
    /// The largest area ratio.
    pub max: f64,
}

/// The area ratios of the next round: `prev` times the rule of the utilisation `util` at the
/// tile of the centre of each movable cell (at the lower-left corners `x`, `y`), bounded by
/// `max_ratio`, then the excess over 1 scaled by one factor so the added area is at most `room`.
/// Returns the ratios, one per object, and what the rationing did.
#[must_use]
pub fn next_ratios(
    m: &PlaceModel,
    xy: (&[f64], &[f64]),
    util: &[f64],
    map: &RouteMap,
    prev: &[f64],
    k: &RoutabilityKnobs,
    room: f64,
) -> (Vec<f64>, Rationed) {
    next_ratios_sized(m, xy, util, map, prev, k, room, None)
}

/// [`next_ratios`] with the area a ratio is relative to taken from the base sizes of `base`
/// (the pin density adjustment included) instead of the true sizes.
#[must_use]
#[allow(clippy::too_many_arguments, reason = "next_ratios and the base sizes")]
pub fn next_ratios_sized(
    m: &PlaceModel,
    (x, y): (&[f64], &[f64]),
    util: &[f64],
    map: &RouteMap,
    prev: &[f64],
    k: &RoutabilityKnobs,
    room: f64,
    base: Option<&Density>,
) -> (Vec<f64>, Rationed) {
    let n = m.objs.len();
    let [ax, ay] = map.grid.axis();
    let mut ratio = vec![1.0; n];
    for_chunks_mut(&mut ratio, GRAIN, |start, chunk| {
        for (j, r) in chunk.iter_mut().enumerate() {
            let i = start + j;
            if !m.objs.movable[i] {
                continue;
            }
            let (w, h) = m.objs.size(i, m.objs.orient[i]);
            #[allow(clippy::cast_possible_truncation, reason = "inside the region")]
            let (cx, cy) = (
                (x[i] + f64::from(w) / 2.0) as i64,
                (y[i] + f64::from(h) / 2.0) as i64,
            );
            let t = map.grid.index(
                ax.at(cx.clamp(ax.lo(), ax.hi())),
                ay.at(cy.clamp(ay.lo(), ay.hi())),
            );
            let u = util[t];
            let dr = if u >= k.min_congestion {
                libm::pow(u / k.min_congestion, k.coef)
            } else {
                1.0
            };
            *r = (prev[i] * dr).clamp(1.0, k.max_ratio);
        }
    });
    let mut extra = vec![0.0; n];
    for_chunks_mut(&mut extra, GRAIN, |start, chunk| {
        for (j, e) in chunk.iter_mut().enumerate() {
            let i = start + j;
            if m.objs.movable[i] {
                let (w, h) = if let Some(d) = base {
                    d.base_size(i)
                } else {
                    let (w, h) = m.objs.size(i, m.objs.orient[i]);
                    (f64::from(w), f64::from(h))
                };
                *e = w * h * (ratio[i] - 1.0);
            }
        }
    });
    let total = tree_reduce(&extra, GRAIN, |c| c.iter().sum::<f64>(), |a, b| a + b).unwrap_or(0.0);
    let scale = if total > room { room / total } else { 1.0 };
    for_chunks_mut(&mut ratio, GRAIN, |_, chunk| {
        for r in chunk.iter_mut() {
            *r = 1.0 + scale * (*r - 1.0);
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
            added: total * scale,
            scale,
            max,
        },
    )
}

/// Why the rounds ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// RC reached `target_rc`.
    Target,
    /// `max_rounds` rounds were run.
    MaxRounds,
    /// `stall_rounds` rounds in a row gained less than `stall_gain`.
    Stall,
    /// There is no room for inflation (checked before the first round; the room does not change
    /// between rounds).
    NoRoom,
    /// No cell is in a tile at or above `min_congestion`, or none can grow further.
    Nothing,
    /// The iteration limit.
    MaxIters,
}

impl Stop {
    fn name(self) -> &'static str {
        match self {
            Self::Target => "target",
            Self::MaxRounds => "max_rounds",
            Self::Stall => "stall",
            Self::NoRoom => "no room",
            Self::Nothing => "nothing to inflate",
            Self::MaxIters => "max_iters",
        }
    }
}

/// The positions and penalty factor of a point of the run.
struct Saved {
    x: Vec<f64>,
    y: Vec<f64>,
    lambda: f64,
}

impl Saved {
    fn take(s: &Solver<'_>, lambda: f64) -> Self {
        Self {
            x: s.st.x.clone(),
            y: s.st.y.clone(),
            lambda,
        }
    }

    fn restore(&self, s: &mut Solver<'_>) {
        s.st.x.copy_from_slice(&self.x);
        s.st.y.copy_from_slice(&self.y);
    }
}

/// The run: the iterations of all descents, in order.
struct Tally {
    iters: usize,
    backtracks: Vec<u32>,
    first_hit: usize,
    hit_count: usize,
}

impl Tally {
    fn add(&mut self, d: &Descent) {
        if d.hits > 0 && self.hit_count == 0 {
            self.first_hit = self.iters + d.first_hit;
        }
        self.hit_count += d.hits;
        self.iters += d.iters;
        self.backtracks.extend_from_slice(&d.backtracks);
    }

    /// Adds a run that went on from a paused one, whose iteration count is the total.
    fn add_resumed(&mut self, d: &Descent) {
        if d.hits > 0 && self.hit_count == 0 {
            self.first_hit = d.first_hit;
        }
        self.hit_count += d.hits;
        self.iters = d.iters;
        self.backtracks.extend_from_slice(&d.backtracks);
    }
}

/// What the rounds did, for the note.
struct Summary {
    rounds: usize,
    kept: usize,
    rc_first: f64,
    rc_kept: f64,
    added: f64,
    max_ratio: f64,
    stop: Stop,
    /// RC after each round, round 0 first.
    rcs: Vec<f64>,
}

/// Runs global placement of a plain design with inflation rounds. See the module docs. The
/// penalty factor and the sizes of the fillers are the solver's; on return the solver holds the
/// positions at `overflow_stop`.
///
/// # Errors
/// The errors of [`crate::gp::global`] and those of [`utilisation`].
#[allow(
    clippy::too_many_lines,
    reason = "one serial loop over the rounds, read top to bottom as the module docs list it"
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
    let phase = |stop: f64, lambda: Option<f64>, used: usize| Phase {
        stop,
        max_iters: base.max_iters.saturating_sub(used),
        lambda,
        buffer: 0,
        prefix: base.prefix,
        per_iter: base.per_iter,
        iter_base: used,
        // The rounds go on from the iteration the run was at; only the first run starts.
        rows: base.rows.map(|r| r.rebased(used, used == 0)),
    };
    let mut tally = Tally {
        iters: 0,
        backtracks: Vec::new(),
        first_hit: 0,
        hit_count: 0,
    };
    let go = |s: &mut Solver<'_>,
              weigher: &mut Option<&mut dyn NetWeigher>,
              stop: f64,
              lambda: Option<f64>,
              tally: &mut Tally,
              env: &mut Env|
     -> Result<Descent, Diagnostic> {
        let _p = env.live.phase("global");
        let d = descend(s, &phase(stop, lambda, tally.iters), weigher, knobs, env)?;
        tally.add(&d);
        Ok(d)
    };
    // The first run goes to the stop overflow and pauses at the check overflow.
    let (check, resume) = {
        let _p = env.live.phase("global");
        let (d, r) = descend_with(
            s,
            &phase(knobs.overflow_stop, None, 0),
            Some(k.check_overflow),
            None,
            weigher,
            knobs,
            env,
        )?;
        tally.add(&d);
        (d, r)
    };
    let mut summary = Summary {
        rounds: 0,
        kept: 0,
        rc_first: 0.0,
        rc_kept: 0.0,
        added: 0.0,
        max_ratio: 1.0,
        stop: Stop::Target,
        rcs: Vec::new(),
    };
    // A run that ended before the check overflow has nothing to measure.
    let paused = resume.is_some();
    let mut result = (check.tau, check.lambda);
    if let Some(resume) = resume {
        env.emit(Diagnostic::new(
            RUDY_SCALE_NOTE,
            format!(
                "routability-driven placement reads RUDY utilisation times rudy_scale {}, a calibration of ours (design page global-placement)",
                k.rudy_scale
            ),
        ));
        let snap = Saved::take(s, check.lambda);
        let mut measured = Measured::take(m, &s.st.x, &s.st.y, map, k.rudy_scale)?;
        let rc0 = measured.rc(map);
        env.events.metric(None, "place.routability.rc", rc0);
        summary.rc_first = rc0;
        summary.rc_kept = rc0;
        summary.rcs.push(rc0);
        summary.stop = Stop::MaxRounds;
        let mut prev = vec![1.0; n];
        let mut best: Option<(Saved, f64, f64)> = None;
        let mut best_rc = f64::INFINITY;
        let mut stall = 0;
        if rc0 <= k.target_rc {
            summary.stop = Stop::Target;
        } else {
            for round in 1..=k.max_rounds {
                let room = s.density.room(k.budget, k.max_density);
                if room <= 0.0 {
                    summary.stop = Stop::NoRoom;
                    break;
                }
                let (ratio, r) = measured.ratios(m, map, &prev, k, room, Some(&s.density));
                if r.added <= 0.0 {
                    summary.stop = Stop::Nothing;
                    break;
                }
                s.density.inflate(m, &ratio);
                s.resize();
                snap.restore(s);
                let d = go(
                    s,
                    weigher,
                    knobs.overflow_stop,
                    Some(snap.lambda),
                    &mut tally,
                    env,
                )?;
                summary.rounds = round;
                measured = Measured::take(m, &s.st.x, &s.st.y, map, k.rudy_scale)?;
                let rc = measured.rc(map);
                env.events.metric(
                    Some(u32::try_from(round).unwrap_or(u32::MAX)),
                    "place.routability.rc",
                    rc,
                );
                summary.rcs.push(rc);
                prev = ratio;
                // Only a round that reached the stop overflow is a candidate.
                if d.tau <= knobs.overflow_stop && rc < best_rc {
                    stall = if rc >= best_rc * (1.0 - k.stall_gain) {
                        stall + 1
                    } else {
                        0
                    };
                    best_rc = rc;
                    best = Some((Saved::take(s, d.lambda), d.tau, d.step));
                    result = (d.tau, d.lambda);
                    summary.kept = round;
                    summary.rc_kept = rc;
                    summary.added = r.added;
                    summary.max_ratio = r.max;
                } else {
                    stall += 1;
                }
                if d.tau > knobs.overflow_stop || tally.iters >= base.max_iters {
                    summary.stop = Stop::MaxIters;
                    break;
                }
                if rc <= k.target_rc {
                    summary.stop = Stop::Target;
                    break;
                }
                if stall >= k.stall_rounds {
                    summary.stop = Stop::Stall;
                    break;
                }
            }
        }
        if let Some((b, tau, step)) = best {
            // The best round's placement at the stop overflow.
            b.restore(s);
            result.0 = tau;
            // A later round that was not kept sent the last row: the figures of the
            // placement that stays follow it, at the same iteration.
            if summary.kept != summary.rounds
                && let Some(rows) = base.rows
            {
                let kept = Figures {
                    overflow: tau,
                    hpwl_dbu: s.hpwl(),
                    lambda: b.lambda,
                    step,
                };
                rows.repeat(&env.live, m.dbu_per_um, &kept);
            }
        } else {
            // No round ran, or none reached the stop: the plain sizes come back and the paused
            // run goes on to the stop as a plain run would, bit for bit.
            if summary.rounds > 0 {
                s.density.inflate(m, &vec![1.0; n]);
                s.resize();
            }
            snap.restore(s);
            let _p = env.live.phase("global");
            // The resumed rows go on after those of the rounds.
            let mut resumed = phase(knobs.overflow_stop, None, 0);
            resumed.rows = base
                .rows
                .map(|r| r.rebased(tally.iters.saturating_sub(check.iters), false));
            let (d, _) = descend_with(s, &resumed, None, Some(resume), weigher, knobs, env)?;
            tally.add_resumed(&d);
            result = (d.tau, d.lambda);
        }
    }
    if paused {
        env.emit(Diagnostic::new(
        ROUTABILITY_ROUNDS,
        format!(
            "{} inflation rounds, round {} kept, RC {:.3} to {:.3}, added area {:.2} percent of the whitespace, largest area ratio {:.2}, ended at {}; RC by round {}",
            summary.rounds,
            summary.kept,
            summary.rc_first,
            summary.rc_kept,
            100.0 * summary.added_share(s.density.whitespace()),
            summary.max_ratio,
            summary.stop.name(),
            summary
                .rcs
                .iter()
                .map(|v| format!("{v:.3}"))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    ));
    } else {
        env.emit(Diagnostic::new(
            ROUTABILITY_ROUNDS,
            format!(
                "no inflation rounds: the run ended at overflow {:.3} without reaching the check overflow {}",
                check.tau, k.check_overflow
            ),
        ));
    }
    let out = Descent {
        iters: tally.iters,
        tau: result.0,
        backtracks: std::mem::take(&mut tally.backtracks),
        lambda: result.1,
        hits: tally.hit_count,
        first_hit: tally.first_hit,
        step: check.step,
    };
    Ok((out, summary.rounds))
}

impl Summary {
    /// The area added by the kept round, as a share of the whitespace.
    fn added_share(&self, ws: f64) -> f64 {
        if ws > 0.0 && self.kept > 0 {
            self.added / ws
        } else {
            0.0
        }
    }
}
