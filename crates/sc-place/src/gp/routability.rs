//! Routability-driven global placement: cell inflation rounds with the estimate of a router.
//!
//! # The method
//!
//! `RePlAce` (TCAD 2019, section V-D, p. 9, Algorithm 5) interrupts the Nesterov loop at a
//! density overflow, measures the routing congestion, inflates the cells of congested tiles,
//! goes back and places again, within a budget of inflated area, until RC is below 1.01 (p. 9;
//! the default of `target_rc` too). The passes of `gpl` of `OpenROAD` (`nesterovPlace.cpp`,
//! `routeBase.cpp`) are the frame, and so are ours; the per-cell rule is not theirs (below).
//!
//! 1. The first run goes to the check overflow (0.3) and pauses there with the whole state of the
//!    loop: positions, momentum, gradients, penalty factor, step and weights (`Resume` of the
//!    solver).
//! 2. A pass measures the placement with the router's estimate ([`Provision`]: per layer, the
//!    demand on the edges of the tiles over the usable capacity the router plans with, built for
//!    the placement it measures, with the pins of its cells as static demand). The use of a
//!    scored tile, a tile with a movable cell centre and a blockage below 0.8, is the demand
//!    summed over the layers over the capacity summed over the layers, on the edges into the
//!    tile (`Xplace`, TCAD, Eq. 23 before its `- 1`; [`utilisation`]). RC is the mean of
//!    ACE(0.5), ACE(1), ACE(2) and ACE(5), the mean utilisation of the 0.5, 1, 2 and 5 percent
//!    most utilised tiles ([`congestion`]; ACE is GLARE, DAC 2012, the mean of the four is
//!    Eq. 14 of `RePlAce` with every weight 1). Below `target_rc` the passes end and the run goes
//!    on from the check as it is.
//! 3. The pass is judged by its routing cost ([`Verdict`]): the wire cost of Xplace-Route (TCAD,
//!    Eq. 26b), the demand above the capacity of every edge of every layer times the wire width
//!    of the layer. The pass of the lowest cost, the shorter wire on a tie, is the best pass and
//!    its state ([`Inflation`]) is kept: it is the placement just measured. A pass with an RC
//!    above [`RC_NEAR`] times the lowest RC so far is never the best one.
//! 4. The next state comes from the momentum rule with deflation (Differentiable Net-Moving and
//!    Local Congestion Mitigation, section III-B, Eq. 11 and 12): the congestion of the cell is
//!    `C = max(0, u - 1)` of the tile of its centre (Xplace-Route, Eq. 23), the step is
//!    `dr = alpha dr_prev + (1 - alpha) delta C` (the
//!    first step is `C`), and the ratio is `clamp(r_prev + dr, ratio_min, ratio_max)`. `delta`
//!    is 1, and negative when the cell is now in a tile with a congestion above 0 and below the
//!    mean and was in one above the mean: only then does `delta C` pull the step down, so only
//!    then does a cell shrink. A cell that moved to a tile with no congestion (`C` 0) has no
//!    `delta C` and keeps `alpha dr_prev`, as the paper prints it.
//!    The defaults are `alpha` 0.4 and the floor 0.9 of the
//!    paper and the ceiling 3, ours (the paper has 2, `RePlAce` 2.5; measured on the design
//!    page); a ratio does not multiply across passes.
//! 5. The area one pass adds is `pass_area` of the core (CRISP, ICCAD 2009, p. 4: 1 percent) net
//!    of the area it frees, and what is left of the budget `budget` of the movable area before
//!    the first pass, whichever is less: the growth steps of all cells are cut by one factor
//!    (`gpl` has the same cut, `scaleInflationToBudget`).
//! 6. The cells change size ([`crate::gp::Density::inflate`], the box keeps its centre). The
//!    fillers follow the net area added so far: removed from the end of the list for added area,
//!    put back for freed area ([`crate::gp::Density::set_fillers`]). When more than one filler
//!    of area is not covered, the target density becomes (cells + remaining fillers) /
//!    whitespace ([`crate::gp::Density::set_target`]).
//!    The target density of each bin follows the map too ([`bin_shape`], `bin_shapes`):
//!    `NTUplace4dr` (TCAD 2018, section V-D, Eq. 1, 2, 23 and 24) caps the area in bin `b` at
//!    `t_b (w h - P_b)` and its congestion removal lowers `t_b` in congested bins; `SimPLR` (ICCAD
//!    2011, Eq. 15) keeps the total feasible by one global target of at most 0.95. Ours: the bins
//!    under a tile of use [`HOT_USE`] or more take the target [`HOT_TARGET`], and every other bin
//!    rises in proportion to its routing room (one minus the use of its tile), up to
//!    [`TARGET_CAP`], so that the target density summed over the
//!    covered area is that of the flat target and the fillers still fill the whitespace to it
//!    ([`crate::gp::Density::set_shape`]). The shape is recomputed from each measured map, so
//!    it is a state of the pass like the ratios ([`Inflation::shape`]).
//! 7. The passes end when the target density is above `max_density`, at `max_rounds`, after
//!    `stall_rounds` passes without a relative gain of `stall_gain` in RC, when
//!    the budget is spent, or when a pass changes no size. The state of the best pass comes back
//!    (the pass inflated last was never measured). Otherwise the next pass goes on from the
//!    placement just measured, with the placement state of the start taken again at the new sizes
//!    (Xplace-Route, TCAD, sections VII-B to VII-D: "re-initializes the placement state
//!    (including density weight, WA coefficient, Nesterov optimizer, etc)"): the penalty factor
//!    from the gradients as at the first start, the smoothing from the overflow, no momentum and
//!    the reference step `v - z_step g`. The paper gives no values; these are those of our own
//!    start. The pass runs to the check overflow again.
//! 8. The last run goes from the state of the best pass (positions and sizes) to `overflow_stop`.
//!
//! # Our choices
//!
//! - The map is the router's: the provider `pattern` of `route.estimate` on the capacity
//!   `route.global` plans on, so placement and routing count one capacity. `gpl` reads RUDY by
//!   default and its own router with `-routability_use_grt`; `RePlAce` calls a global router
//!   at 20 percent overflow. The use of a tile is the reading of Xplace-Route (Eq. 23), over
//!   the layers summed; the worst use of an edge or a layer (`RePlAce`, Eq. 11 and 12) and the
//!   use averaged over a window of tiles were measured and lost on closure (design page).
//!   The blockage of a tile is the share of the nominal track length that obstructions and the
//!   pins take ([`ResourceModel::blockage`]); `gpl` takes it from its router's capacity
//!   reductions, which also hold layer adjustments.
//! - Tiles are scored and inflated as in `gpl` (`markTilesWithMovableArea`, `ignoreEdgeRatio`
//!   0.8): only those with a movable cell centre and a blockage below [`IGNORE_BLOCKAGE`].
//!   `gpl` can also weight the nets of congested tiles (off by default); we weight no net.
//! - The congestion has the level 1 (use above the capacity), not a fitted level: the
//!   quotients of `delta` need both means above 0: a pass with a mean of 0 takes
//!   `delta` 1 (Eq. 12 divides by both).
//! - The best pass is judged by the routing cost, the stall rule counts the gain of RC (`gpl`,
//!   and `RePlAce` on p. 9). The cost does not stall the passes: it is flat for the first
//!   passes of a design with a few hot spots and moves by a few percent when the solver runs
//!   again (design page). RC also stops the passes at `target_rc`, and bounds the choice by the
//!   cost ([`RC_NEAR`], ours): a design that spends its budget in a few passes has passes of
//!   nearly one cost, and the cost alone can keep the first one, before any cell is inflated.
//! - `gpl` rounds the sides to whole units; we keep them real. A removed filler has size 0
//!   instead of leaving the variable list, so the vectors of a paused state stay valid; it has no
//!   charge and no force.
//! - The ratio is by the tile of the cell centre. Fixed objects and fixed macros are never inflated;
//!   a movable macro is refused (`PLC0410`), so the mixed-size flow does not run passes.
//!
//! # Cost, parallelism and memory
//!
//! The map is the estimate of a router (parallel inside it, integer demand per layer and edge,
//! the same at any thread count) on a capacity built for the placement (one pass over the nets
//! for the pins, parallel per net chunk, integer counts). The use, the cost and the ratios are
//! per tile and per cell (`for_chunks_mut`), the sums are `tree_reduce` or integer, so the
//! result does not depend on the thread count. The loop over passes is serial: at most
//! `max_rounds` steps, each of a constant number of passes over the cells and tiles and one
//! estimate, between runs of the (parallel) solver; the estimate is a part of one thread in
//! three of its wall time (design page) and does not grow with the passes. The state of a pass
//! ([`Inflation`]) is three `f64` per object (ratio, step, congestion) and the best pass keeps
//! a second one: 48 bytes per object, and the measured pass keeps a copy of the positions it was
//! measured at (16 bytes per object) and its utilisation (8 bytes per tile). The provision holds
//! the capacity and the router of the last measurement (`8 L T` bytes of capacity per layer and
//! tile with the edge view, and the router of `sc-route`), replaced at the next one. The rest
//! is a constant number of `f64` per object and filler and per tile and does not grow with the
//! passes: the state at the check and the state of the best pass (the loop state, about 10
//! vectors of 16 bytes per variable each), transient arrays of 8 to 48 bytes per object while a
//! pass is built, and 16 bytes per tile for the sums of the use. A pass costs the few iterations
//! that bring the inflated placement back to the check overflow; the last run costs those from
//! the best state to the stop.

#![allow(
    clippy::many_single_char_names,
    reason = "the symbols of the model: m, x, y, k, n, u, r"
)]

use std::sync::atomic::{AtomicBool, Ordering};

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_kernel::{Env, GRAIN, Job, for_chunks_mut, tree_reduce};
use sc_grid::TileGrid;
use sc_grid::capacity::TRACK_FRAC_BITS;
use sc_grid::congestion::{
    Basis, CongestionEstimator, CostClass, DemandView, DirtySet, EstimatorMeta, LayerDetail, Need,
    PlacedView, ace_of, admits, rc_of,
};
use sc_grid::resource::ResourceModel;
use sc_grid::tiles::Tile;

use crate::codes::{ROUTABILITY_ESTIMATOR, ROUTABILITY_ROUNDS, ROUTABILITY_WIRE_RATIO};
use crate::gp::density::Density;
use crate::gp::nesterov::{Descent, First, Phase, Resume, Solver, descend_with};
use crate::knobs::{GlobalKnobs, RoutabilityKnobs};
use crate::model::PlaceModel;
use crate::rudy::ModelView;
use crate::weights::NetWeigher;

/// A tile with a blockage at or above this share of its tracks is not scored and not inflated
/// (`gpl` `ignoreEdgeRatio`, `RouteBaseVars`).
pub const IGNORE_BLOCKAGE: f64 = 0.8;

/// The utilisation of a tile that is not scored: no free track, a blockage of
/// [`IGNORE_BLOCKAGE`] or more, or no movable cell centre in it.
pub const NOT_SCORED: f64 = sc_grid::congestion::NOT_SCORED;

/// The codes of a provider that a pin outside the grid raises; the passes ask the placement
/// model again for the text with the pin and its object.
const PIN_OUTSIDE: [&str; 4] = ["GRD0023", "GRD0024", "GRD0025", "RTE0004"];

/// What the passes read of a congestion map: the capacity and the demand of a placement, per
/// layer, on the grid the router plans on. A provider that builds the capacity from the
/// placement (the pins of the cells are static demand) does it in [`Provision::update`].
pub trait Provision: Send {
    /// What the provider is.
    fn meta(&self) -> EstimatorMeta;

    /// The tile grid of every map.
    fn grid(&self) -> &TileGrid;

    /// Estimates the placement `view`; the capacity and the demand after the call are those of
    /// that placement.
    ///
    /// # Errors
    /// The errors of the provider.
    fn update(&mut self, view: &dyn PlacedView, job: &Job) -> Result<(), Diagnostic>;

    /// The resource model of the last update.
    fn res(&self) -> &ResourceModel;

    /// The demand of the last update.
    fn demand(&self) -> &dyn DemandView;

    /// The wire width of each layer in DBU, lowest first.
    fn widths(&self) -> &[i64];

    /// The free track length of the edges over all layers of the last update, in DBU: the
    /// usable capacity that a wire ratio divides by.
    fn usable_dbu(&self) -> f64;
}

/// A provision with one capacity for every placement: a resource model and the provider on it.
pub struct Fixed<'a> {
    res: &'a ResourceModel,
    est: &'a mut dyn CongestionEstimator,
    widths: Vec<i64>,
}

impl<'a> Fixed<'a> {
    /// The provider `est` over `res`, with the wire width of each layer.
    pub fn new(
        res: &'a ResourceModel,
        est: &'a mut dyn CongestionEstimator,
        widths: Vec<i64>,
    ) -> Self {
        Fixed { res, est, widths }
    }
}

impl Provision for Fixed<'_> {
    fn meta(&self) -> EstimatorMeta {
        self.est.meta()
    }

    fn grid(&self) -> &TileGrid {
        self.res.grid()
    }

    fn update(&mut self, view: &dyn PlacedView, job: &Job) -> Result<(), Diagnostic> {
        self.est
            .update(view, DirtySet::All, self.res, job)
            .map(|_| ())
    }

    fn res(&self) -> &ResourceModel {
        self.res
    }

    fn demand(&self) -> &dyn DemandView {
        self.est.demand()
    }

    fn widths(&self) -> &[i64] {
        &self.widths
    }

    fn usable_dbu(&self) -> f64 {
        self.res.usable_dbu()
    }
}

/// What the passes read: the provision of the congestion map, handed in by the caller. The
/// passes need a per-layer map that a loop can afford ([`Route::NEED`]); any other provider is
/// refused when the step is prepared (`PLC0417`).
pub struct Route<'a> {
    prov: &'a mut dyn Provision,
}

impl<'a> Route<'a> {
    /// What the passes need of a provider.
    pub const NEED: Need = Need {
        layers: LayerDetail::PerLayer,
        max_cost: CostClass::InLoop,
    };

    /// The passes over the map of `prov`.
    ///
    /// # Errors
    /// `PLC0417` when the provider does not give a per-layer map at in-loop cost.
    pub fn new(prov: &'a mut dyn Provision) -> Result<Route<'a>, Diagnostic> {
        let meta = prov.meta();
        if !admits(&meta, &Route::NEED) {
            return Err(Diagnostic::new(
                ROUTABILITY_ESTIMATOR,
                format!(
                    "the estimator `{}` gives {:?} demand at cost {:?} and the routability passes need {:?} demand at cost {:?} or below",
                    meta.id,
                    meta.layers,
                    meta.cost,
                    Route::NEED.layers,
                    Route::NEED.max_cost
                ),
            ));
        }
        Ok(Route { prov })
    }

    /// The name of the phase a measurement runs in.
    #[must_use]
    pub fn phase(&self) -> &'static str {
        self.prov.meta().phase
    }

    /// The usable capacity of the last measurement in DBU.
    #[must_use]
    pub fn usable_dbu(&self) -> f64 {
        self.prov.usable_dbu()
    }

    /// The resource model of the last measurement.
    #[must_use]
    pub fn res(&self) -> &ResourceModel {
        self.prov.res()
    }
}

/// The tile of the centre of movable object `i` at the lower-left corner `x`, `y`.
fn centre_tile(m: &PlaceModel, grid: &TileGrid, x: f64, y: f64, i: usize) -> usize {
    let (w, h) = m.objs.size(i, m.objs.orient[i]);
    tile_at(grid, x + f64::from(w) / 2.0, y + f64::from(h) / 2.0)
}

/// The tile of the point `(x, y)`, clamped to the grid.
fn tile_at(grid: &TileGrid, x: f64, y: f64) -> usize {
    let [ax, ay] = grid.axis();
    #[allow(clippy::cast_possible_truncation, reason = "inside the region")]
    let (cx, cy) = (x as i64, y as i64);
    grid.index(
        ax.at(cx.clamp(ax.lo(), ax.hi())),
        ay.at(cy.clamp(ay.lo(), ay.hi())),
    )
}

/// The use of every tile from the per-layer map: the demand summed over the layers over the
/// capacity summed over the layers, both on the edges into the tile (Xplace-Route, TCAD,
/// Eq. 23 before the `- 1`). A tile without capacity has 0. One integer sum per tile and layer
/// (demand and capacity in `2^-TRACK_FRAC_BITS` DBU), so the use does not depend on the thread
/// count.
fn tile_use(res: &ResourceModel, d: &dyn DemandView) -> Vec<f64> {
    let n = res.grid().len();
    let (mut dem, mut cap) = (vec![0_u64; n], vec![0_u64; n]);
    for l in 0..d.layers() {
        let s = d.slice(l);
        for_chunks_mut(&mut dem, GRAIN, |start, chunk| {
            for (o, v) in chunk.iter_mut().enumerate() {
                *v += s[start + o] << TRACK_FRAC_BITS;
            }
        });
        if let Some(e) = res.edge() {
            for_chunks_mut(&mut cap, GRAIN, |start, chunk| {
                for (o, v) in chunk.iter_mut().enumerate() {
                    #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                    let t = (start + o) as Tile;
                    *v += u64::try_from(e.length(l, t)).unwrap_or(0);
                }
            });
        }
    }
    let mut out = vec![0.0_f64; n];
    for_chunks_mut(&mut out, GRAIN, |start, chunk| {
        for (o, v) in chunk.iter_mut().enumerate() {
            let (dd, cc) = (dem[start + o], cap[start + o]);
            #[allow(clippy::cast_precision_loss, reason = "a length below 2^53")]
            if cc > 0 {
                *v = dd as f64 / cc as f64;
            }
        }
    });
    out
}

/// The routing cost of a map: the wire cost of Xplace-Route (TCAD, Eq. 26b),
/// `sum_{l,t} max(Dmd - Cap, 0) A_wire,l`, with the overflow in DBU of wire over every layer and
/// edge and the area of a unit of wire the layer's width in DBU, so the cost is in square DBU.
/// Each overflow is rounded to a
/// whole DBU before the integer sum, so it does not depend on the thread count.
fn routing_cost(res: &ResourceModel, d: &dyn DemandView, widths: &[i64]) -> u64 {
    // One entry per block of tiles, not per tile: the tiles of a block are read in order.
    const BLOCK: usize = 4096;
    let Some(edge) = res.edge() else {
        return 0;
    };
    let n = res.grid().len();
    let blocks: Vec<usize> = (0..n.div_ceil(BLOCK)).collect();
    let mut total = 0_u64;
    for l in 0..d.layers() {
        let s = d.slice(l);
        let w = u64::try_from(widths.get(l).copied().unwrap_or(1)).unwrap_or(1);
        let sum = tree_reduce(
            &blocks,
            1,
            |c| {
                let mut sum = 0_u64;
                for &b in c {
                    for t in b * BLOCK..((b + 1) * BLOCK).min(n) {
                        #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                        let cap = u64::try_from(edge.length(l, t as Tile)).unwrap_or(0);
                        let over = (s[t] << TRACK_FRAC_BITS).saturating_sub(cap) >> TRACK_FRAC_BITS;
                        sum = sum.saturating_add(over);
                    }
                }
                sum
            },
            u64::saturating_add,
        )
        .unwrap_or(0);
        total = total.saturating_add(sum.saturating_mul(w));
    }
    total
}

/// The utilisation of every tile at the lower-left corners `x`, `y`, from the per-layer map of
/// the placement ([`Route`]) and the cost of the map. A tile is scored only when it has a
/// movable cell centre and a blockage below [`IGNORE_BLOCKAGE`] (`gpl`
/// `markTilesWithMovableArea` and `ignoreEdgeRatio`); any other tile is [`NOT_SCORED`].
///
/// # Errors
/// `PLC0904` (a pin outside the grid, with its object), `PLC0905` and `PLC0906` for the map of
/// `rudy`; the errors of the provider.
fn measure(
    m: &PlaceModel,
    x: &[f64],
    y: &[f64],
    route: &mut Route<'_>,
    job: &Job,
) -> Result<(Vec<f64>, u64), Diagnostic> {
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
    let view = ModelView::new(m, &pos, &m.objs.orient);
    if let Err(e) = route.prov.update(&view, job) {
        // The errors of the RUDY map of a placement are `PLC0904` to `PLC0906`, with the pin and
        // its object named: the same map again gives that error.
        if PIN_OUTSIDE.contains(&e.code().as_str())
            && let Err(placed) = crate::rudy::rudy(m, &pos, &m.objs.orient, route.prov.grid())
        {
            return Err(placed);
        }
        return Err(e);
    }
    let res = route.prov.res();
    let demand = route.prov.demand();
    let cost = routing_cost(res, demand, route.prov.widths());
    let raw = tile_use(res, demand);
    let grid = res.grid();
    // The tiles that hold a movable cell centre. Every task only sets flags, so the mask does
    // not depend on the order of the tasks.
    let held: Vec<AtomicBool> = (0..grid.len()).map(|_| AtomicBool::new(false)).collect();
    let mut idx = vec![0_u8; n];
    for_chunks_mut(&mut idx, GRAIN, |start, chunk| {
        for (k, _) in chunk.iter_mut().enumerate() {
            let i = start + k;
            if m.objs.movable[i] {
                held[centre_tile(m, grid, x[i], y[i], i)].store(true, Ordering::Relaxed);
            }
        }
    });
    let mut util = vec![NOT_SCORED; grid.len()];
    for_chunks_mut(&mut util, GRAIN, |start, chunk| {
        for (k, u) in chunk.iter_mut().enumerate() {
            let t = start + k;
            #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
            let tile = t as Tile;
            if res.length_on(Basis::Edge, tile) > 0
                && res.blockage(tile) < IGNORE_BLOCKAGE
                && held[t].load(Ordering::Relaxed)
            {
                *u = raw[t];
            }
        }
    });
    Ok((util, cost))
}

/// The utilisation of every scored tile of the placement at `x`, `y` (the map of the router per layer, see the module documentation).
///
/// # Errors
/// `PLC0904` (a pin outside the grid, with its object), `PLC0905` and `PLC0906` for the map of
/// `rudy`; the errors of the provider.
pub fn utilisation(
    m: &PlaceModel,
    x: &[f64],
    y: &[f64],
    route: &mut Route<'_>,
    job: &Job,
) -> Result<Vec<f64>, Diagnostic> {
    measure(m, x, y, route, job).map(|(u, _)| u)
}

/// The congestion measure RC: the mean of ACE(0.5), ACE(1), ACE(2) and ACE(5), the mean
/// utilisation of the 0.5, 1, 2 and 5 percent most utilised tiles with a free track (the shares
/// of GLARE, DAC 2012, with the weights 1 of `RePlAce` Eq. 14), over the scored
/// tiles ([`NOT_SCORED`] ones are left out). 0 without scored tiles.
#[must_use]
pub fn congestion(util: &[f64], res: &ResourceModel) -> f64 {
    rc_of(&ace_of(util, &|t| {
        #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
        let t = t as Tile;
        res.length_on(Basis::Edge, t) > 0
    }))
}

/// A placement and the utilisation measured on it. The ratios of a round are looked up at the
/// positions the map was measured on, never at other ones.
#[derive(Clone, Debug)]
pub struct Measured {
    x: Vec<f64>,
    y: Vec<f64>,
    util: Vec<f64>,
    cost: u64,
    rc: f64,
}

impl Measured {
    /// Measures the utilisation ([`utilisation`]) of the lower-left corners `x`, `y` and keeps
    /// them, with the routing cost of the map ([`Verdict`]).
    ///
    /// # Errors
    /// The errors of [`utilisation`].
    pub fn take(
        m: &PlaceModel,
        x: &[f64],
        y: &[f64],
        route: &mut Route<'_>,
        job: &Job,
    ) -> Result<Self, Diagnostic> {
        let (util, cost) = measure(m, x, y, route, job)?;
        let rc = congestion(&util, route.res());
        Ok(Self {
            x: x.to_vec(),
            y: y.to_vec(),
            util,
            cost,
            rc,
        })
    }

    /// The congestion measure RC of the map ([`congestion`]).
    #[must_use]
    pub fn rc(&self) -> f64 {
        self.rc
    }

    /// The verdict of the pass this was measured at, with the HPWL `hpwl` of its placement.
    #[must_use]
    pub fn judge(&self, hpwl: f64) -> Verdict {
        Verdict {
            cost: self.cost,
            hpwl,
            rc: self.rc,
        }
    }

    /// The state of the next pass ([`next_sizes`]) with the cells at the positions the map was
    /// measured on.
    #[must_use]
    pub fn next(&self, sz: &Sizing<'_>, st: &Inflation, allowed: f64) -> (Inflation, Rationed) {
        next_sizes(sz, (&self.x, &self.y), &self.util, st, allowed)
    }
}

/// The largest RC of the pass kept, as a multiple of the lowest RC of the passes so far. Ours: on
/// the corpus every value from 1.1 to 1.3 gives the same passes (design page, "Best pass").
pub const RC_NEAR: f64 = 1.2;

/// The verdict of a measured pass: the routing cost first, the HPWL to break ties, among the
/// passes with an RC near the lowest one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Verdict {
    /// The routing cost of the map (module docs, step 3), in DBU squared (a length of wire times
    /// the width of its layer).
    pub cost: u64,
    /// The HPWL of the placement the map was measured on, in DBU.
    pub hpwl: f64,
    /// The congestion measure RC of the map.
    pub rc: f64,
}

impl Verdict {
    /// Whether the pass is kept in place of `kept`, with `rc_low` the lowest RC of the passes so
    /// far, this one included: a lower cost, or the same cost and a shorter wire. A pass with an
    /// RC above [`RC_NEAR`] times `rc_low` is not kept, and gives way to one that is not.
    #[must_use]
    pub fn beats(&self, kept: &Verdict, rc_low: f64) -> bool {
        let near = |v: &Verdict| v.rc <= RC_NEAR * rc_low;
        match (near(self), near(kept)) {
            (false, _) => false,
            (true, false) => true,
            (true, true) => {
                self.cost < kept.cost || (self.cost == kept.cost && self.hpwl < kept.hpwl)
            }
        }
    }
}

/// Everything a pass changes, and nothing else. A clone is a mark: with the solver `Resume` it
/// is a whole state to go back to.
#[derive(Clone, Debug, PartialEq)]
pub struct Inflation {
    /// The inflations applied to get here (0 before the first).
    pub pass: usize,
    /// The area ratio `r_i` of every object, 1 for a fixed object and a macro.
    pub ratio: Vec<f64>,
    /// The step `dr_i` the rule asked for in the last pass (before the cut of the growth by
    /// one factor), empty before the first.
    pub step: Vec<f64>,
    /// The congestion `C_i` of the last measured pass, empty before the first.
    pub cong: Vec<f64>,
    /// The mean congestion `Cbar` of the scored tiles of the last measured pass.
    pub mean: f64,
    /// The area added so far, after deflation.
    pub spent: f64,
    /// The fillers that carry charge.
    pub fillers: usize,
    /// The target density in force.
    pub target: f64,
    /// The target density before the first pass.
    pub target0: f64,
    /// The factor on the target density of every density bin ([`bin_shape`]); empty before the
    /// first pass.
    pub shape: Vec<f64>,
}

impl Inflation {
    /// The state before the first pass: every ratio 1, `fillers` fillers, target density
    /// `target`.
    #[must_use]
    pub fn start(n: usize, fillers: usize, target: f64) -> Self {
        Self {
            pass: 0,
            ratio: vec![1.0; n],
            step: Vec::new(),
            cong: Vec::new(),
            mean: 0.0,
            spent: 0.0,
            fillers,
            target,
            target0: target,
            shape: Vec::new(),
        }
    }
}

/// What one pass of inflation asked for and got.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rationed {
    /// The area the rule asked to add, `sum a_i (r_i - prev_i)` over the cells that grow.
    pub wanted: f64,
    /// The area the rule frees, `sum a_i (prev_i - r_i)` over the cells that shrink.
    pub freed: f64,
    /// The cells that shrink.
    pub shrunk: usize,
    /// The net area added, after rationing: `scale * wanted - freed`.
    pub added: f64,
    /// The factor on every growth step, at most 1.
    pub scale: f64,
    /// The largest ratio.
    pub max: f64,
}

/// The congestion `C = max(0, u - 1)` of a tile with use `u`, the demand over the capacity
/// (Xplace-Route, Eq. 23). A tile that is not scored has none: `None`.
fn congestion_of(u: f64) -> Option<f64> {
    (u >= 0.0).then(|| (u - 1.0).max(0.0))
}

/// The mean `Cbar` of the congestion over the scored tiles.
fn mean_congestion(util: &[f64]) -> f64 {
    let (sum, n) = tree_reduce(
        util,
        GRAIN,
        |c| {
            c.iter().fold((0.0, 0_usize), |(s, n), &u| {
                congestion_of(u).map_or((s, n), |v| (s + v, n + 1))
            })
        },
        |a, b| (a.0 + b.0, a.1 + b.1),
    )
    .unwrap_or((0.0, 0));
    #[allow(clippy::cast_precision_loss, reason = "a tile count")]
    if n == 0 { 0.0 } else { sum / n as f64 }
}

/// What a pass reads to size the cells: the model, the map the tiles of the cells come from, the
/// knobs and the density model with the base sizes.
#[derive(Clone, Copy)]
pub struct Sizing<'a> {
    /// The placement model.
    pub m: &'a PlaceModel,
    /// The resource model of the map.
    pub grid: &'a TileGrid,
    /// The knobs of the passes.
    pub k: &'a RoutabilityKnobs,
    /// The density model (base sizes, fillers, whitespace).
    pub base: &'a Density,
}

/// The ratio each cell asks for, its step and its congestion, and the mean congestion of the
/// scored tiles: the momentum rule with deflation (module docs) on the cells at `(x, y)`.
fn ask_steps(
    sz: &Sizing<'_>,
    (x, y): (&[f64], &[f64]),
    util: &[f64],
    st: &Inflation,
) -> (Vec<[f64; 3]>, f64) {
    let (m, k) = (sz.m, sz.k);
    let mean = mean_congestion(util);
    let first = st.cong.is_empty();
    let alpha = k.momentum;
    let mut ask = vec![[1.0_f64, 0.0, 0.0]; m.objs.len()];
    for_chunks_mut(&mut ask, GRAIN, |start, chunk| {
        for (j, o) in chunk.iter_mut().enumerate() {
            let i = start + j;
            if !m.objs.movable[i] {
                continue;
            }
            let prev = st.ratio[i];
            let t = centre_tile(m, sz.grid, x[i], y[i], i);
            let ci = congestion_of(util[t]).unwrap_or(0.0);
            // Eq. 11 and 12: the step is the congestion at the first pass (`dr_1 = C_1`), then
            // the momentum of the last step and the congestion times `delta`.
            let dr = if first {
                ci
            } else {
                let (c0, m0) = (st.cong[i], st.mean);
                // The cell is below the mean and was above it: `delta` is negative and the step
                // deflates. The quotients need both means above 0 (ours; Eq. 12 divides by
                // both).
                let delta = if ci < mean && c0 > m0 && m0 > 0.0 && mean > 0.0 {
                    -(c0 * mean - ci * m0) / (m0 * mean)
                } else {
                    1.0
                };
                alpha * st.step[i] + (1.0 - alpha) * delta * ci
            };
            *o = [(prev + dr).clamp(k.ratio_min, k.ratio_max), dr, ci];
        }
    });
    (ask, mean)
}

/// The area the asks add (`wanted`), the area they free and the cells that shrink.
fn area_of_asks(sz: &Sizing<'_>, ask: &[[f64; 3]], st: &Inflation) -> (f64, f64, usize) {
    let mut area = vec![0.0; ask.len()];
    for_chunks_mut(&mut area, GRAIN, |start, chunk| {
        for (j, a) in chunk.iter_mut().enumerate() {
            let i = start + j;
            if sz.m.objs.movable[i] {
                let (w, h) = sz.base.base_size(i);
                *a = w * h * (ask[i][0] - st.ratio[i]);
            }
        }
    });
    tree_reduce(
        &area,
        GRAIN,
        |c| {
            c.iter().fold((0.0, 0.0, 0_usize), |(g, f, n), &a| {
                if a > 0.0 {
                    (g + a, f, n)
                } else {
                    (g, f - a, n + usize::from(a < 0.0))
                }
            })
        },
        |a, b| (a.0 + b.0, a.1 + b.1, a.2 + b.2),
    )
    .unwrap_or((0.0, 0.0, 0))
}

/// The fillers that stay and the target density once `spent` area is added in all: whole fillers
/// are taken for the net area, a freed area puts them back, and with area not covered by
/// fillers the target density is the share of the whitespace that cells and fillers fill.
fn fillers_and_target(base: &Density, st: &Inflation, spent: f64) -> (usize, f64) {
    let (plan_fillers, _) = base.fillers();
    let fa = base.filler_area_one();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a non-negative count, bounded by the plan"
    )]
    let taken = if fa > 0.0 {
        ((spent.max(0.0) / fa).floor() as usize).min(plan_fillers)
    } else {
        0
    };
    let fillers = plan_fillers - taken;
    #[allow(clippy::cast_precision_loss, reason = "a filler count")]
    let target = if spent - taken as f64 * fa > fa {
        (base.base_area() + spent + fa * fillers as f64) / base.whitespace()
    } else {
        st.target0
    };
    (fillers, target)
}

/// The use of a tile at and above which the density bins under it are lowered: the use above
/// which the detailed router fails a window (ours: it clears windows below 0.7 and fails above
/// 0.8 on ibex.full; design page).
pub const HOT_USE: f64 = 0.8;

/// The target density of a hot bin (ours, the hand-padded experiment of the design page, measured
/// against the published rule).
pub const HOT_TARGET: f64 = 0.5;

/// The most the target density of any bin may rise to when the hot bins are lowered (ours,
/// measured; `SimPLR` caps its global target at 0.95).
pub const TARGET_CAP: f64 = 0.93;

/// The factor on the target density of every bin from the lowered ones: a bin with `lower < 1`
/// takes it (cut by one common factor when the others cannot make up for it) and each of the
/// others rises by `k room_b`, up to `cap` (a factor on the target), with `k` such that the sum
/// of `shape * cover` equals that of `cover`: the fillers still fill the whitespace to the
/// target. `room` is the routing room of each bin, from 0 up (the bins that route most easily
/// take most of the area) and `cover` the share of each bin that rows cover. Empty (the same
/// target everywhere) when nothing is lowered or nothing can rise.
///
/// `NTUplace4dr` (TCAD 2018, section V-D) gives a bin a larger gain for cells the smaller its
/// overflow is; the form `k room_b` is ours (design page).
#[must_use]
pub fn bin_shape(lower: &[f64], room: &[f64], cover: &[f64], cap: f64) -> Vec<f64> {
    let n = lower.len();
    let idx: Vec<usize> = (0..n).collect();
    // The deficit of the lowered bins, and what the free bins take at the cap.
    let (deficit, at_cap) = tree_reduce(
        &idx,
        GRAIN,
        |c| {
            c.iter().fold((0.0, 0.0), |(d, f), &i| {
                if lower[i] < 1.0 {
                    (d + cover[i] * (1.0 - lower[i]), f)
                } else if room[i] > 0.0 {
                    (d, f + cover[i])
                } else {
                    (d, f)
                }
            })
        },
        |a, b| (a.0 + b.0, a.1 + b.1),
    )
    .unwrap_or((0.0, 0.0));
    let top = (cap - 1.0).max(0.0);
    if deficit <= 0.0 || at_cap <= 0.0 || top <= 0.0 {
        return Vec::new();
    }
    // What the free bins take for the amount `k`: the sum of `cover min(top, k room)`; it grows
    // with `k` up to `top` times the free cover.
    let taken = |k: f64| {
        tree_reduce(
            &idx,
            GRAIN,
            |c| {
                c.iter()
                    .filter(|&&i| lower[i] >= 1.0)
                    .map(|&i| cover[i] * (k * room[i]).min(top))
                    .sum::<f64>()
            },
            |a, b| a + b,
        )
        .unwrap_or(0.0)
    };
    let full = top * at_cap;
    let (k, keep) = if full <= deficit {
        // Every free bin is at the cap and the lowering is cut to what they take.
        (f64::INFINITY, full / deficit)
    } else {
        // `k` by bisection on a fixed number of steps, the same at any thread count.
        let least = (0..n)
            .filter(|&i| lower[i] >= 1.0 && room[i] > 0.0)
            .map(|i| room[i])
            .fold(f64::INFINITY, f64::min);
        let (mut lo, mut hi) = (0.0, top / least);
        for _ in 0..100 {
            let mid = f64::midpoint(lo, hi);
            if taken(mid) < deficit {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        (hi, 1.0)
    };
    let mut out = vec![1.0; n];
    for_chunks_mut(&mut out, GRAIN, |start, chunk| {
        for (j, o) in chunk.iter_mut().enumerate() {
            let i = start + j;
            *o = if lower[i] < 1.0 {
                1.0 - keep * (1.0 - lower[i])
            } else {
                1.0 + (k * room[i]).min(top)
            };
        }
    });
    out
}

/// The factor on the target density of every density bin from the use of the tiles under the
/// bin centres, for the target `target`: [`HOT_TARGET`] over `target` for a bin under a tile of
/// use [`HOT_USE`] or more, the others raised in proportion to their routing room, one minus the
/// use of the tile (a tile that is not scored has all of it) ([`bin_shape`]). Empty when no bin
/// is hot, or nothing can rise.
fn bin_shapes(sz: &Sizing<'_>, util: &[f64], target: f64) -> Vec<f64> {
    let d = sz.base;
    let n = d.bins() * d.bins();
    let hot = (HOT_TARGET / target).min(1.0);
    let mut lower = vec![1.0; n];
    let mut room = vec![1.0; n];
    for_chunks_mut(&mut lower, GRAIN, |start, chunk| {
        for (k, o) in chunk.iter_mut().enumerate() {
            let (cx, cy) = d.bin_centre(start + k);
            if util[tile_at(sz.grid, cx, cy)] >= HOT_USE {
                *o = hot;
            }
        }
    });
    for_chunks_mut(&mut room, GRAIN, |start, chunk| {
        for (k, o) in chunk.iter_mut().enumerate() {
            let (cx, cy) = d.bin_centre(start + k);
            let u = util[tile_at(sz.grid, cx, cy)];
            if u >= 0.0 {
                *o = (1.0 - u).max(0.0);
            }
        }
    });
    bin_shape(&lower, &room, &d.cover(), TARGET_CAP / target)
}

/// Whether a pass changes nothing: no cell asks for area or frees any, and the shape of the
/// target density is the one in force. A changed shape is work: the next run goes on from it.
#[must_use]
pub fn is_idle(r: &Rationed, st: &Inflation, next: &Inflation) -> bool {
    r.wanted <= 0.0 && r.freed <= 0.0 && next.shape == st.shape
}

/// Puts the density model in the state `st`: the sizes, the fillers, the target density and the
/// shape of the target. The next pass and the return to the best pass both use it.
pub fn apply(d: &mut Density, m: &PlaceModel, st: &Inflation) {
    d.inflate(m, &st.ratio);
    d.set_fillers(st.fillers);
    if (d.target() - st.target).abs() > 0.0 {
        d.set_target(st.target);
    }
    d.set_shape(&st.shape);
}

/// The state of the next pass from the state `st` that was measured (`util` at the cell
/// positions `x`, `y`): the momentum rule with deflation (module docs). A cell takes the
/// congestion of the tile of its centre; the sides grow by the square root of the ratio
/// ([`Density::inflate`]). The growth steps of the pass are cut by one factor so that the net
/// area added is at most `allowed`; a cell that shrinks frees area, which the cut counts. The
/// fillers follow the net area and the target density rises when they are used up. Parallel per
/// cell and per tile, sums in a fixed tree.
#[must_use]
pub fn next_sizes(
    sz: &Sizing<'_>,
    pos: (&[f64], &[f64]),
    util: &[f64],
    st: &Inflation,
    allowed: f64,
) -> (Inflation, Rationed) {
    let (ask, mean) = ask_steps(sz, pos, util, st);
    let (wanted, freed, shrunk) = area_of_asks(sz, &ask, st);
    let scale = if wanted > allowed + freed {
        ((allowed + freed) / wanted).max(0.0)
    } else {
        1.0
    };
    let mut ratio = vec![1.0; ask.len()];
    for_chunks_mut(&mut ratio, GRAIN, |start, chunk| {
        for (j, r) in chunk.iter_mut().enumerate() {
            let i = start + j;
            let prev = st.ratio[i];
            *r = if ask[i][0] > prev {
                prev + scale * (ask[i][0] - prev)
            } else {
                ask[i][0]
            };
        }
    });
    let max = tree_reduce(
        &ratio,
        GRAIN,
        |c| c.iter().copied().fold(1.0, f64::max),
        f64::max,
    )
    .unwrap_or(1.0);
    let added = scale * wanted - freed;
    let spent = st.spent + added;
    let (fillers, target) = fillers_and_target(sz.base, st, spent);
    (
        Inflation {
            pass: st.pass + 1,
            ratio,
            step: ask.iter().map(|o| o[1]).collect(),
            cong: ask.iter().map(|o| o[2]).collect(),
            mean,
            spent,
            fillers,
            target,
            target0: st.target0,
            shape: bin_shapes(sz, util, target),
        },
        Rationed {
            wanted,
            freed,
            shrunk,
            added,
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
    /// No cell is in a tile above its capacity.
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

/// The run: the iterations of all descents, in order. A descent that goes on from a paused
/// state counts only the iterations it ran.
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

/// What the passes did, for the note.
struct Summary {
    passes: usize,
    kept: usize,
    rc_first: f64,
    rc_kept: f64,
    cost_kept: u64,
    spent: f64,
    target: f64,
    stop: Stop,
    /// RC of each pass, the first first.
    rcs: Vec<f64>,
    /// The routing cost of each pass, the first first.
    costs: Vec<u64>,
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
    route: &mut Route<'_>,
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
    // One descent: from the start or from a paused state, to `stop`, pausing at `pause`.
    let go = |s: &mut Solver<'_>,
              weigher: &mut Option<&mut dyn NetWeigher>,
              pause: Option<f64>,
              from: Option<Resume>,
              pass: bool,
              tally: &mut Tally,
              env: &mut Env|
     -> Result<(Descent, Option<Resume>), Diagnostic> {
        let at = from.as_ref().map_or(0, Resume::iters);
        let fresh = from.is_none() && tally.total == 0;
        let iter_base = tally.total.saturating_sub(at);
        let phase = Phase {
            stop: knobs.overflow_stop,
            max_iters: at + base.max_iters.saturating_sub(tally.total),
            lambda: First::Balanced,
            buffer: 0,
            prefix: base.prefix,
            per_iter: base.per_iter,
            iter_base,
            pass,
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
        cost_kept: 0,
        spent: 0.0,
        target: s.density.target(),
        stop: Stop::MaxIters,
        rcs: Vec::new(),
        costs: Vec::new(),
        wires: Vec::new(),
    };
    // The first descent goes to the check overflow and pauses there with the whole loop state.
    let (mut last, paused) = go(
        s,
        weigher,
        Some(k.check_overflow),
        None,
        false,
        &mut tally,
        env,
    )?;
    // A run that ended before the check overflow has nothing to measure.
    let reached = paused.is_some();
    if let Some(mut state) = paused {
        let base_area = s.density.base_area();
        let budget = k.budget * base_area;
        let (plan_fillers, _) = s.density.fillers();
        #[allow(clippy::cast_precision_loss, reason = "an area below 2^53")]
        let cap_pass = k.pass_area * m.region.area() as f64;
        let mut st = Inflation::start(n, plan_fillers, s.density.target());
        // The pass number, the state and the verdict of the best pass (`Verdict::beats`).
        let mut best: Option<(usize, Inflation, Verdict)> = None;
        let mut best_resume: Option<Resume> = None;
        let mut rc_low = f64::INFINITY;
        let mut rc_ref = f64::INFINITY;
        let mut no_gain = 0;
        let onward: Option<Resume>;
        let mut refresh_onward = false;
        loop {
            summary.passes += 1;
            let pass = summary.passes;
            let measured = {
                let _p = env.live.phase(route.phase());
                Measured::take(m, &s.st.x, &s.st.y, route, &env.job)?
            };
            let verdict = measured.judge(s.hpwl());
            let rc = verdict.rc;
            let tag = Some(u32::try_from(pass).unwrap_or(u32::MAX));
            env.events.metric(tag, "place.routability.rc", rc);
            #[allow(clippy::cast_precision_loss, reason = "a cost below 2^53")]
            env.events
                .metric(tag, "place.routability.cost", verdict.cost as f64);
            summary.rcs.push(rc);
            summary.wires.push(verdict.hpwl);
            summary.costs.push(verdict.cost);
            if pass == 1 {
                summary.rc_first = rc;
            }
            if rc < k.target_rc {
                // Target reached: the run goes on from the state it is in.
                summary.stop = Stop::Target;
                summary.kept = pass;
                summary.rc_kept = rc;
                summary.cost_kept = verdict.cost;
                summary.spent = st.spent;
                summary.target = s.density.target();
                onward = Some(state);
                break;
            }
            // The state of the placement just measured, kept when it is the better pass.
            rc_low = rc_low.min(rc);
            if best.as_ref().is_none_or(|b| verdict.beats(&b.2, rc_low)) {
                best = Some((pass, st.clone(), verdict));
                best_resume = Some(state.clone());
            }
            // The stop rule counts the passes without a gain in RC, as `gpl` and `RePlAce` do
            // (p. 9: no gain of 0.008 over four rounds). The cost of a pass is no stop measure:
            // it is flat for the first passes of a design with a few hot spots, and moves by a
            // few percent when the solver runs again, so it ends the passes before the sizes
            // have had an effect (design page).
            if rc_ref.is_infinite() || (rc_ref - rc) > rc_ref * k.stall_gain {
                rc_ref = rc;
                no_gain = 0;
            } else {
                no_gain += 1;
            }
            let allowed = cap_pass.min(budget - st.spent).max(0.0);
            let sz = Sizing {
                m,
                grid: route.res().grid(),
                k,
                base: &s.density,
            };
            let (next, r) = measured.next(&sz, &st, allowed);
            #[allow(clippy::cast_precision_loss, reason = "a count and an area below 2^53")]
            {
                env.events.metric(tag, "place.routability.freed", r.freed);
                env.events
                    .metric(tag, "place.routability.shrunk", r.shrunk as f64);
            }
            let ended;
            let mut keep_state = false;
            if is_idle(&r, &st, &next) {
                // Nothing to change: the sizes and the shape stay and a run again would give the
                // same state.
                ended = Some(Stop::Nothing);
                keep_state = best.as_ref().is_some_and(|b| b.0 == pass);
            } else {
                let budget_spent = next.spent >= budget * (1.0 - 1e-9);
                apply(&mut s.density, m, &next);
                st = next;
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
                    apply(&mut s.density, m, &b.1);
                    s.resize();
                }
                if let Some(b) = b {
                    summary.kept = b.0;
                    summary.rc_kept = b.2.rc;
                    summary.cost_kept = b.2.cost;
                    summary.spent = b.1.spent;
                    summary.target = b.1.target;
                }
                refresh_onward = !keep_state;
                onward = Some(if keep_state {
                    state
                } else {
                    best_resume.take().unwrap_or(state)
                });
                break;
            }
            s.resize();
            // The next pass goes on from the placement just measured with the placement state of
            // the start taken again at the new sizes (`Solver::reinit`).
            let mut from = state.clone();
            s.reinit(&mut from, knobs)?;
            let (d, next) = go(
                s,
                weigher,
                Some(k.check_overflow),
                Some(from),
                true,
                &mut tally,
                env,
            )?;
            last = d;
            if let Some(chk) = next {
                state = chk;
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
            let (d, _) = go(s, weigher, None, Some(from), false, &mut tally, env)?;
            last = d;
        }
    }
    if reached {
        env.emit(Diagnostic::new(
            ROUTABILITY_ROUNDS,
            format!(
                "{} inflation passes, pass {} kept (routing cost {} square DBU), RC {:.3} to {:.3}, added area {:.2} percent of the movable area, target density {:.4}, ended at {}; RC by pass {}; routing cost by pass {}",
                summary.passes,
                summary.kept,
                summary.cost_kept,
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
                    .join(" "),
                summary
                    .costs
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        ));
        let usable = route.usable_dbu();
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
        first: None,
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
