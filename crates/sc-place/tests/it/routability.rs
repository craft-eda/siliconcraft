//! Routability-driven placement: the inflation rule, the rationing, the density model under
//! inflation and the passes of `global_routable`.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::needless_range_loop,
    clippy::manual_assert_eq,
    clippy::many_single_char_names,
    reason = "tests; hand values compared exactly, bit vectors compared without printing"
)]

use std::fmt::Write as _;

use crate::common;

use common::{design, model, synthetic};
use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs;
use craft_core::id::LayerId;
use craft_kernel::{Env, Job, run_at};
use sc_grid::TileGrid;
use sc_grid::capacity::{CapacityMap, LayerMap};
use sc_grid::congestion::{
    Basis, Changed, CongestionEstimator, CostClass, DemandView, DirtySet, ESTIMATE_PHASES,
    EstimatorMeta, LayerDetail, PlacedView, UpdateKind,
};
use sc_grid::resource::ResourceModel;
use sc_grid::rudy::RudyEstimator;
use sc_place::gp::filler;
use sc_place::gp::routability::{
    HOT_TARGET, HOT_USE, Inflation, Measured, Rationed, Sizing, TARGET_CAP, Verdict, apply,
    bin_shape, congestion, is_idle, next_sizes, utilisation,
};
use sc_place::knobs::{GlobalKnobs, RoutabilityKnobs};
use sc_place::rudy::{DEMAND_FRAC_BITS, rudy};
use sc_place::{
    Density, Fixed, GpState, Init, NetWeigher, PlaceModel, Route, global, global_routable,
};

/// The model the passes read: the capacity of two layers, one horizontal and one vertical.
type RouteMap = ResourceModel;

/// The RUDY wire of the placement as the demand on the edges of two layers (half on each), a
/// stand-in for the map of the router where a test needs a map with a known relation to the
/// placement. It is a per-layer provider at the cost of a loop.
#[derive(Default)]
struct TwoLayers {
    rudy: RudyEstimator,
    d: [Vec<u64>; 2],
}

impl DemandView for TwoLayers {
    fn detail(&self) -> LayerDetail {
        LayerDetail::PerLayer
    }
    fn layers(&self) -> usize {
        2
    }
    fn tiles(&self) -> usize {
        self.d[0].len()
    }
    fn basis(&self) -> Basis {
        Basis::Edge
    }
    fn frac_bits(&self) -> u32 {
        0
    }
    fn get(&self, layer: usize, tile: u32) -> u64 {
        self.d[layer][tile as usize]
    }
}

impl CongestionEstimator for TwoLayers {
    fn meta(&self) -> EstimatorMeta {
        EstimatorMeta {
            id: "two-layers",
            layers: LayerDetail::PerLayer,
            update: UpdateKind::Rebuild,
            cost: CostClass::InLoop,
            phase: ESTIMATE_PHASES[1],
        }
    }
    fn update(
        &mut self,
        view: &dyn PlacedView,
        dirty: DirtySet<'_>,
        res: &ResourceModel,
        job: &Job,
    ) -> Result<Changed, craft_api::diag::Diagnostic> {
        self.rudy.update(view, dirty, res, job)?;
        let whole = self.rudy.demand().slice(0).into_owned();
        let up = |v: u64| (v + (1 << (DEMAND_FRAC_BITS - 1))) >> DEMAND_FRAC_BITS;
        self.d[0] = whole.iter().map(|&v| up(v) / 2).collect();
        self.d[1] = whole.iter().map(|&v| up(v) - up(v) / 2).collect();
        Ok(Changed { nets: Vec::new() })
    }
    fn demand(&self) -> &dyn DemandView {
        self
    }
    fn state_digest(&self) -> [u8; 32] {
        [0; 32]
    }
}

/// The capacity of two layers on `grid` with `cap[t]` of free track length in each tile in all
/// (`frac` fractional bits, half on each layer, whole tracks of the tile length).
fn route_map(grid: TileGrid, cap: &[i64], frac: u32) -> ResourceModel {
    assert_eq!(frac, 8);
    let [ax, ay] = grid.axis();
    let layers = (0..2)
        .map(|l| {
            let horizontal = l == 0;
            let tracks = (0..grid.len())
                .map(|t| {
                    let (i, j) = grid.coords(t);
                    let along = if horizontal { ax.len(i) } else { ay.len(j) };
                    u32::try_from(cap[t] / 2 / along).unwrap_or(u32::MAX)
                })
                .collect();
            LayerMap {
                id: LayerId::new(l),
                horizontal,
                tracks,
                track_count: 1,
                total_dbu: 0,
                blocked_dbu: 0,
            }
        })
        .collect();
    ResourceModel::new(CapacityMap::from_layers(grid, layers).unwrap())
}

/// The provision of `map` and the provider `est`, one DBU of width per layer.
fn fixed<'a>(map: &'a ResourceModel, est: &'a mut dyn CongestionEstimator) -> Fixed<'a> {
    Fixed::new(map, est, vec![1, 1])
}

/// `utilisation` with the stand-in provider.
fn util_of(
    m: &PlaceModel,
    x: &[f64],
    y: &[f64],
    map: &ResourceModel,
) -> Result<Vec<f64>, craft_api::diag::Diagnostic> {
    let mut est = TwoLayers::default();
    let mut prov = fixed(map, &mut est);
    let mut route = Route::new(&mut prov)?;
    utilisation(m, x, y, &mut route, &Job::new(None))
}

/// `Measured::take` with the stand-in provider.
fn take_of(
    m: &PlaceModel,
    x: &[f64],
    y: &[f64],
    map: &ResourceModel,
) -> Result<Measured, craft_api::diag::Diagnostic> {
    let mut est = TwoLayers::default();
    let mut prov = fixed(map, &mut est);
    let mut route = Route::new(&mut prov)?;
    Measured::take(m, x, y, &mut route, &Job::new(None))
}

/// `global_routable` with the stand-in provider.
fn routable(
    m: &PlaceModel,
    init: Init,
    k: &GlobalKnobs,
    w: Option<&mut dyn NetWeigher>,
    map: &ResourceModel,
    env: &mut craft_kernel::Env,
) -> Result<sc_place::GpResult, craft_api::diag::Diagnostic> {
    let mut est = TwoLayers::default();
    let mut prov = fixed(map, &mut est);
    let mut route = Route::new(&mut prov)?;
    global_routable(m, init, k, w, &mut route, env)
}

const FRAC: u32 = 8;

fn synth(n: usize) -> PlaceModel {
    model(&design(&synthetic(n, 11))).0
}

/// A grid of tiles of `tile` DBU over the region of `m`.
fn grid_of(m: &PlaceModel, tile: i32) -> TileGrid {
    TileGrid::new(m.region, tile, tile).unwrap()
}

/// A map with the same free track length in every tile.
fn flat(grid: TileGrid, per_tile: i64) -> RouteMap {
    let n = grid.len();
    route_map(grid, &vec![per_tile; n], FRAC)
}

fn knobs() -> RoutabilityKnobs {
    RoutabilityKnobs::default()
}

/// The tile of the lower-left corner of the first movable cell.
fn tile_of_first_cell(m: &PlaceModel, map: &RouteMap, x: &[f64], y: &[f64]) -> (usize, usize) {
    let i = (0..m.objs.len()).find(|&i| m.objs.movable[i]).unwrap();
    let (w, h) = m.objs.size(i, m.objs.orient[i]);
    let [ax, ay] = map.grid().axis();
    let t = map.grid().index(
        ax.at((x[i] + f64::from(w) / 2.0) as i64),
        ay.at((y[i] + f64::from(h) / 2.0) as i64),
    );
    (i, t)
}

/// A hand model: four cells in four tiles of a map of 8 DBU tiles, every other movable cell in a
/// tile of its own far from them, and the density model of the design.
struct Hand {
    m: PlaceModel,
    map: RouteMap,
    d: Density,
    cells: [usize; 4],
    x: Vec<f64>,
    y: Vec<f64>,
    plan: usize,
}

/// The tile `(i, j)` of the hand model.
const HOME: (usize, usize) = (4, 4);

fn hand() -> Hand {
    let m = synth(200);
    let map = flat(grid_of(&m, 8), 1000);
    let gk = GlobalKnobs {
        target_density: 0.9,
        ..GlobalKnobs::default()
    };
    let plan = filler::plan(&m, &gk).unwrap();
    let d = Density::new(&m, &plan, &gk).unwrap();
    let movable: Vec<usize> = (0..m.objs.len()).filter(|&i| m.objs.movable[i]).collect();
    let cells = [movable[0], movable[1], movable[2], movable[3]];
    let g = map.grid();
    let corner = |(i, j): (usize, usize)| {
        (
            f64::from(g.x_span(i).0) + 1.0,
            f64::from(g.y_span(j).0) + 1.0,
        )
    };
    let mut x = vec![0.0; m.objs.len()];
    let mut y = vec![0.0; m.objs.len()];
    for &i in &movable {
        (x[i], y[i]) = corner(HOME);
    }
    for (k, &i) in cells.iter().enumerate() {
        (x[i], y[i]) = corner((k, 0));
    }
    Hand {
        m,
        map,
        d,
        cells,
        x,
        y,
        plan: plan.count,
    }
}

impl Hand {
    /// The utilisation of every tile: `base`, with `set` tiles at their value.
    fn util(&self, base: f64, set: &[((usize, usize), f64)]) -> Vec<f64> {
        let g = self.map.grid();
        let mut u = vec![base; g.len()];
        for &((i, j), v) in set {
            u[g.index(i, j)] = v;
        }
        u
    }

    /// The tile `k` of the four cells: `(k, 0)`.
    fn t(k: usize) -> (usize, usize) {
        (k, 0)
    }

    fn state(&self) -> Inflation {
        Inflation::start(self.m.objs.len(), self.plan, self.d.target())
    }

    fn next(&self, util: &[f64], st: &Inflation, allowed: f64) -> (Inflation, Rationed) {
        let k = knobs();
        let sz = Sizing {
            m: &self.m,
            grid: self.map.grid(),
            k: &k,
            base: &self.d,
        };
        next_sizes(&sz, (&self.x, &self.y), util, st, allowed)
    }

    /// The area `sum a_i (r_i - 1)` of a state, from the base sizes.
    fn added(&self, st: &Inflation) -> f64 {
        (0..self.m.objs.len())
            .filter(|&i| self.m.objs.movable[i])
            .map(|i| {
                let (w, h) = self.d.base_size(i);
                w * h * (st.ratio[i] - 1.0)
            })
            .sum()
    }
}

/// The start of the solver with every cell moved off the first tile row and column, which have no
/// edge into them.
fn start(m: &PlaceModel) -> (Vec<f64>, Vec<f64>) {
    let s = GpState::new(m, 0);
    (
        s.x.iter().map(|v| v + 20.0).collect(),
        s.y.iter().map(|v| v + 20.0).collect(),
    )
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-12 * b.abs().max(1.0)
}

/// The momentum rule of Eq. 11 and 12, written out for one cell.
fn momentum(prev: f64, step0: f64, c0: f64, m0: f64, c: f64, mean: f64) -> (f64, f64) {
    let delta = if c < mean && c0 > m0 {
        -(c0 * mean - c * m0) / (m0 * mean)
    } else {
        1.0
    };
    let dr = 0.4 * step0 + 0.6 * delta * c;
    ((prev + dr).clamp(0.9, 3.0), dr)
}

#[test]
fn momentum_follows_the_published_steps_and_deflates_a_cell_that_left_the_hot_tiles() {
    let h = hand();
    let n = h.map.grid().len() as f64;
    let c = |u: f64| (u - 1.0).max(0.0);
    // Pass 1: the first step is the congestion itself (r_0 = 1, dr_1 = C_1).
    let u1 = h.util(
        0.5,
        &[(Hand::t(0), 2.0), (Hand::t(1), 1.5), (Hand::t(2), 0.5)],
    );
    let (s1, r1) = h.next(&u1, &h.state(), 1e18);
    let cs = [c(2.0), c(1.5), 0.0, 0.0];
    for k in 0..4 {
        let want = (1.0 + cs[k]).clamp(0.9, 3.0);
        assert!(
            close(s1.ratio[h.cells[k]], want),
            "{k}: {}",
            s1.ratio[h.cells[k]]
        );
        assert!(close(s1.step[h.cells[k]], cs[k]));
    }
    let mean1 = (c(2.0) + c(1.5)) / n;
    assert!(close(s1.mean, mean1), "{} {mean1}", s1.mean);
    assert_eq!(r1.freed, 0.0);
    // Pass 2: every other tile is hot, so the mean is high; the first cell is in a tile with
    // little congestion, below the mean, and was above the mean: it deflates by delta.
    let mut set: Vec<((usize, usize), f64)> = vec![];
    let g = h.map.grid();
    for j in 1..g.ny() {
        for i in 0..g.nx() {
            if (i, j) != HOME {
                set.push(((i, j), 2.0));
            }
        }
    }
    set.push((Hand::t(0), 1.05));
    set.push((Hand::t(1), 2.0));
    set.push((Hand::t(2), 1.2));
    let u2 = h.util(2.0, &set);
    let (s2, _) = h.next(&u2, &s1, 1e18);
    let mean2 = {
        let tot: f64 = u2.iter().map(|&u| c(u)).sum();
        tot / n
    };
    // The third cell was not above the mean before (it had no congestion) and is below it now:
    // its `delta` stays 1, since Eq. 12 deflates only a cell that left a tile above the mean.
    for k in 0..3 {
        let c1 = cs[k];
        let c2 = c([1.05, 2.0, 1.2][k]);
        let (want, dr) = momentum(
            s1.ratio[h.cells[k]],
            s1.step[h.cells[k]],
            c1,
            mean1,
            c2,
            mean2,
        );
        assert!(
            close(s2.ratio[h.cells[k]], want),
            "{k}: {} {want}",
            s2.ratio[h.cells[k]]
        );
        assert!(
            close(s2.step[h.cells[k]], dr),
            "{k}: {} {dr}",
            s2.step[h.cells[k]]
        );
    }
    assert_eq!(
        s2.ratio[h.cells[0]], 0.9,
        "the cell that left the hot tiles shrinks to the floor"
    );
    assert!(s2.ratio[h.cells[1]] > s1.ratio[h.cells[1]] - 1e-12);
}

#[test]
fn a_cell_that_left_the_hot_tiles_is_deflated_and_its_area_returns_as_fillers() {
    let h = hand();
    let fa = h.d.filler_area_one();
    // Pass 1: the home tile of the cells is hot, every other tile is cool: the cells grow and
    // use up fillers.
    let u1 = h.util(0.5, &[(HOME, 2.0)]);
    let (s1, r1) = h.next(&u1, &h.state(), 1e18);
    assert!(r1.added > 0.0);
    let taken = (r1.added / fa).floor() as usize;
    assert_eq!(s1.fillers, h.plan - taken.min(h.plan));
    assert!(s1.fillers < h.plan, "the pass uses fillers");
    // Pass 2: every other tile is hot, so the mean congestion is high, and the home tile is
    // below it: the cells that were above the mean before deflate, and the freed area comes back
    // as fillers.
    let u2 = h.util(2.0, &[(HOME, 1.05)]);
    let (s2, r2) = h.next(&u2, &s1, 1e18);
    assert!(r2.freed > 0.0 && r2.added < 0.0, "{r2:?}");
    assert!(s2.spent < s1.spent);
    let back = (s2.spent.max(0.0) / fa).floor() as usize;
    assert_eq!(s2.fillers, h.plan - back.min(h.plan));
    assert!(s2.fillers > s1.fillers, "{} {}", s2.fillers, s1.fillers);
    assert!(s2.ratio.iter().all(|&r| r >= 0.9 - 1e-12));
}

#[test]
fn a_pass_that_asks_for_more_than_allowed_adds_exactly_what_is_allowed() {
    let h = hand();
    // Four cells ask for area; every other cell has no congestion and keeps its size.
    let util = h.util(
        0.95,
        &[
            (Hand::t(0), 2.0),
            (Hand::t(1), 2.0),
            (Hand::t(2), 2.0),
            (Hand::t(3), 2.0),
        ],
    );
    let (full, rf) = h.next(&util, &h.state(), 1e18);
    assert_eq!(rf.scale, 1.0);
    let ask = h.added(&full);
    assert!(ask > 0.0 && close(ask, rf.wanted));
    for share in [0.5, 0.25, 0.01] {
        let allowed = ask * share;
        let (cut, r) = h.next(&util, &h.state(), allowed);
        assert!(close(r.scale, share), "{} {share}", r.scale);
        assert!(
            (r.added - allowed).abs() <= 1e-9 * allowed,
            "{} {allowed}",
            r.added
        );
        let got = h.added(&cut);
        assert!((got - allowed).abs() <= 1e-9 * allowed, "{got} {allowed}");
    }
}

#[test]
fn the_area_a_cell_frees_is_credited_to_the_cut_of_the_others() {
    let h = hand();
    // Pass 1: the first cell is in a hot tile and grows to twice its area.
    let u1 = h.util(0.5, &[(Hand::t(0), 2.0)]);
    let (s1, _) = h.next(&u1, &h.state(), 1e18);
    assert_eq!(s1.ratio[h.cells[0]], 2.0);
    // Pass 2: it is in a cool tile among hot ones and deflates, every other cell asks for 0.6 of
    // its area. The net area of the pass is cut to half of what is asked: what the first cell
    // frees is counted, so the net is the allowed area and not that less the freed one.
    let u2 = h.util(2.0, &[(Hand::t(0), 1.05)]);
    let (_, full) = h.next(&u2, &s1, 1e18);
    assert!(
        full.freed > 0.0 && full.wanted > 100.0 * full.freed,
        "{full:?}"
    );
    let allowed = (full.wanted - full.freed) / 2.0;
    let (cut, r) = h.next(&u2, &s1, allowed);
    assert!(r.scale < 1.0);
    assert!(
        (r.added - allowed).abs() <= 1e-9 * allowed,
        "{} {allowed}",
        r.added
    );
    let net = h.added(&cut) - h.added(&s1);
    assert!((net - allowed).abs() <= 1e-9 * allowed, "{net} {allowed}");
}

#[test]
fn a_state_is_a_mark_the_same_pass_from_a_clone_gives_the_same_bits() {
    let h = hand();
    let util = h.util(0.6, &[(Hand::t(0), 2.0), (Hand::t(1), 1.5)]);
    let (s1, _) = h.next(&util, &h.state(), 1e18);
    let mark = s1.clone();
    let (s2, _) = h.next(&util, &s1, 1e18);
    let (s3, _) = h.next(&util, &s2, 1e18);
    let (again, _) = h.next(&util, &mark, 1e18);
    let (again, _) = h.next(&util, &again, 1e18);
    assert_eq!(again, s3);
    let bits = |s: &Inflation| s.ratio.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&again), bits(&s3));
}

#[test]
fn no_cell_leaves_the_bounds_after_any_number_of_passes() {
    let h = hand();
    let g = h.map.grid().len();
    // A fixed seed; the utilisation of every tile changes at every pass.
    let mut s = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s >> 11) as f64 / (1_u64 << 53) as f64
    };
    let (lo, hi) = (knobs().ratio_min, knobs().ratio_max);
    let mut st = h.state();
    for pass in 0..40 {
        let util: Vec<f64> = (0..g).map(|_| next() * 4.0).collect();
        let allowed = if pass % 3 == 0 { 1e18 } else { 5.0 };
        st = h.next(&util, &st, allowed).0;
        for i in 0..h.m.objs.len() {
            let r = st.ratio[i];
            if h.m.objs.movable[i] {
                assert!(r >= lo - 1e-12 && r <= hi + 1e-12, "pass {pass}: {r}");
            } else {
                assert_eq!(r, 1.0, "a fixed object never changes");
            }
        }
    }
}

#[test]
fn the_best_pass_is_the_lowest_routing_cost_and_the_wire_breaks_a_tie() {
    let low_cost_high_rc = Verdict {
        cost: 5,
        hpwl: 90.0,
        rc: 1.15,
    };
    let high_cost_low_rc = Verdict {
        cost: 9,
        hpwl: 10.0,
        rc: 1.0,
    };
    assert!(low_cost_high_rc.beats(&high_cost_low_rc, 1.0));
    assert!(!high_cost_low_rc.beats(&low_cost_high_rc, 1.0));
    let tie = Verdict {
        hpwl: 80.0,
        ..low_cost_high_rc
    };
    assert!(tie.beats(&low_cost_high_rc, 1.0));
    assert!(!low_cost_high_rc.beats(&tie, 1.0));
    assert!(!tie.beats(&tie, 1.0));
}

/// The pass kept of a list of (cost, RC), from 1, chosen as the passes come.
fn kept_of(passes: &[(u64, f64)]) -> usize {
    let mut low = f64::INFINITY;
    let mut kept: Option<(usize, Verdict)> = None;
    for (i, &(cost, rc)) in passes.iter().enumerate() {
        let v = Verdict {
            cost,
            hpwl: 1.0,
            rc,
        };
        low = low.min(rc);
        if kept.as_ref().is_none_or(|(_, k)| v.beats(k, low)) {
            kept = Some((i + 1, v));
        }
    }
    kept.unwrap().0
}

#[test]
fn a_pass_far_above_the_lowest_rc_is_not_kept_for_its_cost() {
    // The passes of cva6.default on sky130: the first one, with no cell inflated, has the lowest
    // cost by 0.01 to 5 percent and an RC 50 to 60 percent above the last one (#2192).
    assert_eq!(
        kept_of(&[(31_066, 6.138), (31_319, 4.528), (31_070, 3.783)]),
        3
    );
    assert_eq!(
        kept_of(&[(30_331, 5.463), (33_322, 4.385), (31_790, 3.603)]),
        3
    );
    // The passes of cva6.narrow: the second one is 6 percent above the lowest RC and stays.
    assert_eq!(
        kept_of(&[(67_742, 4.871), (67_448, 3.756), (70_689, 3.551)]),
        2
    );
    // A later pass of a low cost and a far RC does not replace a near one.
    assert_eq!(kept_of(&[(9, 1.0), (5, 1.3)]), 1);
}

#[test]
fn the_routing_cost_is_the_overflow_of_every_layer_edge_times_the_wire_width() {
    let m = synth(300);
    let map = flat(grid_of(&m, 16), 1000);
    let s = GpState::new(&m, 0);
    // The demand of the stand-in provider at the same positions, read again by hand.
    let pos: Vec<_> = (0..m.objs.len())
        .map(|i| {
            if m.objs.movable[i] {
                craft_core::geom::Point {
                    x: s.x[i].round() as i32,
                    y: s.y[i].round() as i32,
                }
            } else {
                m.objs.at[i]
            }
        })
        .collect();
    let mut est = TwoLayers::default();
    let view = sc_place::rudy::ModelView::new(&m, &pos, &m.objs.orient);
    est.update(&view, DirtySet::All, &map, &Job::new(None))
        .unwrap();
    let edge = map.edge().unwrap();
    let widths = [3_u64, 5];
    let mut want = 0_u64;
    for l in 0..2 {
        let d = est.demand().slice(l);
        for t in 0..map.grid().len() {
            let cap = edge.length(l, t as u32) as u64;
            want += ((d[t] << 8).saturating_sub(cap) >> 8) * widths[l];
        }
    }
    assert!(want > 0, "the capacity is small enough to overflow");
    let mut prov = Fixed::new(&map, &mut est, vec![3, 5]);
    let mut route = Route::new(&mut prov).unwrap();
    let meas = Measured::take(&m, &s.x, &s.y, &mut route, &Job::new(None)).unwrap();
    assert_eq!(meas.judge(1.0).cost, want);
    // With room for all of it only the demand on a first row or column of tiles, which have no
    // edge into them on one layer, is over capacity.
    let roomy = flat(grid_of(&m, 16), 1 << 40);
    let mut est = TwoLayers::default();
    let mut prov = fixed(&roomy, &mut est);
    let mut route = Route::new(&mut prov).unwrap();
    let few = Measured::take(&m, &s.x, &s.y, &mut route, &Job::new(None)).unwrap();
    let g = roomy.grid();
    let mut rim = 0_u64;
    for l in 0..2 {
        let d = est.demand().slice(l);
        for t in 0..g.len() {
            let (i, j) = g.coords(t);
            if (l == 0 && i == 0) || (l == 1 && j == 0) {
                rim += d[t];
            }
        }
    }
    assert_eq!(few.judge(1.0).cost, rim);
    assert!(few.judge(1.0).cost < want);
}

#[test]
fn rc_is_the_mean_of_the_four_ace_shares() {
    let m = synth(200);
    // 200 tiles with free tracks: the 0.5 percent is 1 tile, the 1 percent is 2 tiles.
    let g = TileGrid::new(
        craft_core::geom::Rect::new(
            craft_core::geom::Point { x: 0, y: 0 },
            craft_core::geom::Point { x: 200, y: 1 },
        ),
        1,
        1,
    )
    .unwrap();
    let mut cap = vec![10; g.len()];
    cap[0] = 0;
    let map = route_map(g, &cap, FRAC);
    let mut util = vec![0.5; map.grid().len()];
    util[7] = 3.0;
    util[8] = 2.0;
    // A tile with no free track never counts, whatever its value.
    util[0] = 100.0;
    let _ = &m;
    // 199 ranked tiles: 0.5 percent is 1 tile (3.0), 1 percent is 2 tiles (mean 2.5), 2 percent
    // is 4 tiles (3, 2 and two of 0.5: mean 1.5) and 5 percent is 10 tiles (3, 2 and eight of
    // 0.5: mean 0.9). RC is the mean of the four (`RePlAce` Eq. 14 with every weight 1).
    let want = (3.0 + 2.5 + 1.5 + 0.9) / 4.0;
    let got = congestion(&util, &map);
    assert!((got - want).abs() < 1e-12, "RC {got}, want {want}");
}

#[test]
fn utilisation_is_the_demand_of_the_layers_over_the_edge_capacity() {
    let m = synth(300);
    let g = grid_of(&m, 16);
    let (sx, sy) = start(&m);
    let cap = 1 << 12;
    let map = flat(g, cap);
    let u = util_of(&m, &sx, &sy, &map).unwrap();
    // The demand of the stand-in at the same positions.
    let pos: Vec<_> = (0..m.objs.len())
        .map(|i| {
            if m.objs.movable[i] {
                craft_core::geom::Point {
                    x: sx[i].round() as i32,
                    y: sy[i].round() as i32,
                }
            } else {
                m.objs.at[i]
            }
        })
        .collect();
    let mut est = TwoLayers::default();
    let view = sc_place::rudy::ModelView::new(&m, &pos, &m.objs.orient);
    est.update(&view, DirtySet::All, &map, &Job::new(None))
        .unwrap();
    let edge = map.edge().unwrap();
    // A tile away from the first row and column has both edges: the use is the demand of both
    // layers over the capacity of both, on the edges into the tile.
    let mut checked = 0;
    for t in 0..u.len() {
        let (i, j) = map.grid().coords(t);
        if u[t] < 0.0 || i == 0 || j == 0 {
            continue;
        }
        let d: u64 = (0..2).map(|l| est.demand().get(l, t as u32)).sum();
        let c: i64 = (0..2).map(|l| edge.length(l, t as u32)).sum();
        let want = (d << 8) as f64 / c as f64;
        assert!(
            (u[t] - want).abs() < 1e-12 * want.max(1.0),
            "{} {want}",
            u[t]
        );
        checked += 1;
    }
    assert!(checked > 0);
}

#[test]
fn inflation_changes_the_cells_and_leaves_the_fillers() {
    let m = synth(500);
    let gk = GlobalKnobs {
        target_density: 0.7,
        ..GlobalKnobs::default()
    };
    let plan = filler::plan(&m, &gk).unwrap();
    let mut d = Density::new(&m, &plan, &gk).unwrap();
    let n = m.objs.len();
    let fill = |d: &Density| -> f64 {
        (n..n + plan.count)
            .map(|f| {
                let (w, h) = d.size(f);
                w * h
            })
            .sum()
    };
    let before = fill(&d);
    let first = (0..n).find(|&i| m.objs.movable[i]).unwrap();
    let (w0, h0) = d.size(first);
    let mut ratio = vec![1.0; n];
    ratio[first] = 4.0;
    let added = d.inflate(&m, &ratio);
    assert!((added - 3.0 * w0 * h0).abs() < 1e-6, "{added}");
    let (w, h) = d.size(first);
    assert!((w - 2.0 * w0).abs() < 1e-9 && (h - 2.0 * h0).abs() < 1e-9);
    assert_eq!(d.movable_area(), d.base_area() + added);
    // The fillers are the caller's: inflation does not touch them.
    assert_eq!(fill(&d), before);
    // A second call replaces the first: the ratios are relative to the base sizes.
    let again = d.inflate(&m, &ratio);
    assert_eq!(again, added);
    d.inflate(&m, &vec![1.0; n]);
    assert_eq!(d.size(first), (w0, h0));
}

#[test]
fn removed_fillers_carry_no_area_and_the_target_density_can_rise() {
    let m = synth(500);
    let gk = GlobalKnobs {
        target_density: 0.7,
        ..GlobalKnobs::default()
    };
    let plan = filler::plan(&m, &gk).unwrap();
    let mut d = Density::new(&m, &plan, &gk).unwrap();
    let n = m.objs.len();
    assert_eq!(d.fillers(), (plan.count, plan.count));
    assert!(plan.count >= 4, "{}", plan.count);
    let cut = plan.count / 2;
    // The last fillers go first.
    d.set_fillers(plan.count - cut);
    assert_eq!(d.fillers(), (plan.count, plan.count - cut));
    assert_eq!(d.size(n + plan.count - cut - 1), (plan.w, plan.h));
    for f in n + plan.count - cut..n + plan.count {
        assert_eq!(d.size(f), (0.0, 0.0), "filler {f}");
    }
    // They come back at their size, and more than the plan is the plan.
    d.set_fillers(plan.count + 5);
    assert_eq!(d.fillers(), (plan.count, plan.count));
    assert_eq!(d.size(n + plan.count - 1), (plan.w, plan.h));
    assert_eq!(d.target(), 0.7);
    d.set_target(0.8);
    assert_eq!(d.target(), 0.8);
}

/// A map whose capacity makes the RUDY utilisation of the placed design about `level`.
fn calibrated(m: &PlaceModel, tile: i32, level: f64) -> RouteMap {
    let mut env = Env::default();
    let r = global(m, Init::Center, &GlobalKnobs::default(), None, &mut env).unwrap();
    let grid = grid_of(m, tile);
    let pos: Vec<_> = (0..m.objs.len())
        .map(|i| {
            if m.objs.movable[i] {
                craft_core::geom::Point {
                    x: r.x[i].round() as i32,
                    y: r.y[i].round() as i32,
                }
            } else {
                m.objs.at[i]
            }
        })
        .collect();
    let d = rudy(m, &pos, &m.objs.orient, &grid).unwrap();
    let mean = d.demand.iter().sum::<i64>() as f64 / d.demand.len() as f64;
    let cap = mean / f64::from(1_u32 << DEMAND_FRAC_BITS) * f64::from(1_u32 << FRAC) / level;
    flat(grid, cap as i64)
}

fn rounds_knobs() -> GlobalKnobs {
    GlobalKnobs {
        target_density: 0.7,
        routability: RoutabilityKnobs {
            enabled: true,
            target_rc: 0.01,
            ..RoutabilityKnobs::default()
        },
        ..GlobalKnobs::default()
    }
}

fn run_rounds(
    m: &PlaceModel,
    map: &RouteMap,
    k: &GlobalKnobs,
    threads: usize,
) -> (Vec<u64>, usize, Vec<Diagnostic>) {
    run_at(threads, || {
        let mut env = Env {
            step: "gp".into(),
            seed: 3,
            ..Env::default()
        };
        let r = routable(m, Init::Center, k, None, map, &mut env).unwrap();
        let (diags, met) = env.events.take_sorted();
        let mut out: Vec<u64> = r.x.iter().chain(&r.y).map(|v| v.to_bits()).collect();
        out.push(r.tau.to_bits());
        out.extend(r.backtracks.iter().map(|&b| u64::from(b)));
        out.extend(
            met.iter()
                .filter(|x| x.name.starts_with("place.global"))
                .map(|x| x.value.to_bits()),
        );
        (out, r.iters, diags.into_iter().map(|(_, _, d)| d).collect())
    })
    .unwrap()
}

fn passes_of(diags: &[Diagnostic]) -> usize {
    let d = diags
        .iter()
        .find(|d| d.code().as_str() == "PLC0412")
        .unwrap();
    d.message.split(' ').next().unwrap().parse().unwrap()
}

#[test]
fn passes_inflate_note_and_end_with_the_summary() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 0.8);
    let k = rounds_knobs();
    let (_, iters, diags) = run_rounds(&m, &map, &k, 2);
    assert!(iters > 10);
    assert!(passes_of(&diags) >= 2, "{diags:?}");
    // The run is longer than one without passes: each pass runs again from the snapshot overflow.
    let mut env = Env::default();
    let plain = global(
        &m,
        Init::Center,
        &GlobalKnobs {
            routability: RoutabilityKnobs::default(),
            ..k
        },
        None,
        &mut env,
    )
    .unwrap();
    assert!(iters > plain.iters, "{iters} {}", plain.iters);
}

#[test]
fn passes_do_not_depend_on_the_thread_count() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 0.8);
    let k = rounds_knobs();
    let one = run_rounds(&m, &map, &k, 1);
    assert!(passes_of(&one.2) >= 2);
    assert!(one.0 == run_rounds(&m, &map, &k, 8).0, "8 threads");
    assert!(one.0 == run_rounds(&m, &map, &k, 16).0, "16 threads");
}

#[test]
fn a_weigher_with_rounds_gives_the_same_bits_at_any_thread_count() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 0.8);
    let k = rounds_knobs();
    let at = |threads: usize| run_at(threads, || weighted_bits(&m, &map, &k)).unwrap();
    let one = at(1);
    assert!(one.1 >= 2, "{} updates", one.1);
    assert!(one == at(8), "8 threads");
    assert!(one == at(16), "16 threads");
}

#[test]
fn off_is_the_plain_solver_bit_for_bit() {
    let m = synth(1500);
    let map = flat(grid_of(&m, 12), 1000);
    let k = GlobalKnobs {
        target_density: 0.7,
        ..GlobalKnobs::default()
    };
    let bits = |r: &sc_place::GpResult| -> Vec<u64> {
        r.x.iter().chain(&r.y).map(|v| v.to_bits()).collect()
    };
    let mut e1 = Env::default();
    let a = global(&m, Init::Center, &k, None, &mut e1).unwrap();
    let mut e2 = Env::default();
    let b = routable(&m, Init::Center, &k, None, &map, &mut e2).unwrap();
    assert!(bits(&a) == bits(&b));
    assert_eq!(a.iters, b.iters);
}

#[test]
fn a_run_that_needs_no_rounds_is_the_plain_run_bit_for_bit_when_the_cells_have_no_signal_pins() {
    // The run pauses at the snapshot and at the check overflow, finds RC at the target and goes
    // on from the same iteration: positions, iteration count and every metric equal the plain run's.
    // The cells have no signal pins, so the pin density adjustment of the passes changes no size.
    let mut m = synth(3000);
    m.objs.signal_pins.fill(0);
    let map = calibrated(&m, 12, 0.8);
    let mut k = rounds_knobs();
    k.routability.target_rc = 1.0e6;
    let off = GlobalKnobs {
        routability: RoutabilityKnobs::default(),
        ..k
    };
    let plain = run_at(2, || {
        let mut env = Env {
            step: "gp".into(),
            seed: 3,
            ..Env::default()
        };
        let r = global(&m, Init::Center, &off, None, &mut env).unwrap();
        let (_, met) = env.events.take_sorted();
        let mut out: Vec<u64> = r.x.iter().chain(&r.y).map(|v| v.to_bits()).collect();
        out.push(r.tau.to_bits());
        out.extend(r.backtracks.iter().map(|&b| u64::from(b)));
        out.extend(
            met.iter()
                .filter(|x| x.name.starts_with("place.global"))
                .map(|x| x.value.to_bits()),
        );
        (out, r.iters)
    })
    .unwrap();
    let (bits, iters, diags) = run_rounds(&m, &map, &k, 2);
    assert_eq!(passes_of(&diags), 1);
    let note = diags
        .iter()
        .find(|d| d.code().as_str() == "PLC0412")
        .unwrap();
    assert!(note.message.contains("ended at target"), "{}", note.message);
    assert_eq!(iters, plain.1);
    assert!(bits == plain.0);
}

fn added_percent(diags: &[Diagnostic]) -> f64 {
    let d = diags
        .iter()
        .find(|d| d.code().as_str() == "PLC0412")
        .unwrap();
    d.message
        .split("added area ")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn the_budget_bounds_the_area_the_passes_add() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 1.6);
    let mut k = rounds_knobs();
    k.routability.budget = 0.02;
    let (_, _, diags) = run_rounds(&m, &map, &k, 2);
    let pct = added_percent(&diags);
    assert!(pct <= 2.0 + 1e-9, "{pct}");
    let mut k = rounds_knobs();
    k.routability.budget = 0.3;
    let (_, _, diags) = run_rounds(&m, &map, &k, 2);
    let pct = added_percent(&diags);
    assert!(pct <= 30.0 + 1e-9, "{pct}");
}

/// The data file with the routability defaults of `gpl` and the place in its source of each.
fn gpl_values() -> toml::Table {
    let text = include_str!("../data/gpl_routability.toml");
    text.parse().unwrap()
}

fn as_f64(v: &toml::Value) -> f64 {
    v.as_float()
        .or_else(|| v.as_integer().map(|i| i as f64))
        .unwrap()
}

/// The defaults are those of `gpl`, read from the data file that cites the source: the engine
/// knobs and the registry knobs both.
#[test]
fn the_defaults_are_those_of_gpl() {
    let table = gpl_values();
    let rows = table["value"].as_array().unwrap();
    assert!(rows.len() >= 7, "every knob of the rule is listed");
    let k = RoutabilityKnobs::default();
    let defs = sc_place::knobs::PlaceRoutabilityKnobs::defs();
    for r in rows {
        let name = r["knob"].as_str().unwrap();
        assert!(
            !r["source"].as_str().unwrap().is_empty(),
            "{name} cites its source"
        );
        let want = as_f64(&r["value"]);
        let got = match name {
            "check_overflow" => k.check_overflow,
            "max_density" => k.max_density,
            "target_rc" => k.target_rc,
            "budget" => k.budget,
            "stall_gain" => k.stall_gain,
            "stall_rounds" => k.stall_rounds as f64,
            "max_rounds" => k.max_rounds as f64,
            other => panic!("{other} is not mapped"),
        };
        assert_eq!(got, want, "engine default of {name}");
        let def = defs
            .iter()
            .find(|d| d.name == format!("place.routability.{name}"))
            .unwrap();
        let reg = match def.default.clone() {
            craft_api::knob::KnobValue::Float(v) => v,
            craft_api::knob::KnobValue::Int(v) => v as f64,
            other => panic!("{other:?}"),
        };
        assert_eq!(reg, want, "registry default of {name}");
    }
    let c = table["constant"].as_array().unwrap();
    let ignore = c
        .iter()
        .find(|r| r["name"].as_str() == Some("ignore_blockage"))
        .unwrap();
    assert_eq!(
        sc_place::gp::routability::IGNORE_BLOCKAGE,
        as_f64(&ignore["value"])
    );
}

/// The defaults of the momentum rule are the values of the paper (Differentiable Net-Moving and
/// Local Congestion Mitigation, section III-B: alpha 0.4, ratio from 0.9; the largest ratio is that of `gpl`) and the area one pass
/// adds is the 1 percent of the core of CRISP (ICCAD 2009, p. 4), in the engine and in the
/// registry.
#[test]
fn the_momentum_defaults_are_those_of_the_paper_and_the_pass_area_is_that_of_crisp() {
    let k = RoutabilityKnobs::default();
    assert_eq!((k.momentum, k.ratio_min, k.ratio_max), (0.4, 0.9, 3.0));
    assert_eq!(k.pass_area, 0.01);
    let defs = sc_place::knobs::PlaceRoutabilityKnobs::defs();
    for (name, want) in [
        ("momentum", 0.4),
        ("ratio_min", 0.9),
        ("ratio_max", 3.0),
        ("pass_area", 0.01),
    ] {
        let def = defs
            .iter()
            .find(|d| d.name == format!("place.routability.{name}"))
            .unwrap();
        assert_eq!(
            def.default,
            craft_api::knob::KnobValue::Float(want),
            "{name}"
        );
    }
}

/// A tile with a blockage at or above the ignore ratio, or without a movable cell centre, is not
/// scored: it has no utilisation and is left out of RC.
#[test]
fn tiles_without_a_cell_or_with_a_heavy_blockage_are_not_scored() {
    use sc_place::gp::routability::NOT_SCORED;
    let m = synth(300);
    let g = grid_of(&m, 16);
    let (x, y) = start(&m);
    let n = g.len();
    let cap = vec![1 << 20; n];
    let open = route_map(g.clone(), &cap, FRAC);
    let base = util_of(&m, &x, &y, &open).unwrap();
    let held: Vec<usize> = (0..n).filter(|&t| base[t] != NOT_SCORED).collect();
    assert!(
        !held.is_empty() && held.len() < n,
        "some tiles hold a cell, some do not"
    );
    let t = held[0];
    let mut free = cap.clone();
    free[t] = (cap[t] as f64 * 0.15) as i64;
    let heavy = route_map(g.clone(), &free, FRAC)
        .with_nominal(cap.clone())
        .unwrap();
    assert_eq!(util_of(&m, &x, &y, &heavy).unwrap()[t], NOT_SCORED);
    free[t] = (cap[t] as f64 * 0.25) as i64;
    let light = route_map(g, &free, FRAC).with_nominal(cap).unwrap();
    let u = util_of(&m, &x, &y, &light).unwrap();
    assert!(u[t] >= 0.0);
    let rc = congestion(&base, &open);
    let top = base.iter().copied().fold(0.0, f64::max);
    assert!(rc <= top && rc > 0.0);
}

#[test]
fn a_knob_out_of_range_is_plc0409() {
    let m = synth(200);
    let map = flat(grid_of(&m, 16), 1000);
    for (name, f) in [
        (
            "budget",
            (|k: &mut RoutabilityKnobs| k.budget = 0.0) as fn(&mut RoutabilityKnobs),
        ),
        ("check_overflow", |k| k.check_overflow = 1.5),
        ("pass_area", |k| k.pass_area = 0.0),
        ("stall_rounds", |k| k.stall_rounds = 0),
        ("pass_area", |k| k.pass_area = 1.5),
        ("momentum", |k| k.momentum = 1.5),
        ("ratio_min", |k| k.ratio_min = 0.0),
        ("ratio_max", |k| k.ratio_max = 0.5),
    ] {
        let mut k = rounds_knobs();
        f(&mut k.routability);
        let mut env = Env::default();
        let e = routable(&m, Init::Center, &k, None, &map, &mut env).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0409", "{name}");
        assert!(e.message.starts_with(name), "{}", e.message);
    }
}

#[test]
fn a_macro_design_is_plc0410() {
    let m = model(&design(&common::synthetic_mixed(200, 2, 5))).0;
    let map = flat(grid_of(&m, 16), 1000);
    let mut env = Env::default();
    let e = routable(&m, Init::Center, &rounds_knobs(), None, &map, &mut env).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0410");
    assert!(e.message.contains("movable macro"), "{}", e.message);
}

/// A weigher with a schedule and a state: every 10 iterations the weight of every net whose
/// number is a multiple of 3 grows by one. It counts its updates and the phases it was told.
#[derive(Default)]
struct Steps {
    calls: usize,
    phases: usize,
}

impl NetWeigher for Steps {
    fn due(&mut self, iter: usize, _overflow: f64) -> bool {
        iter == 1 || iter.is_multiple_of(10)
    }

    fn phase(&mut self, _prefix: &str) {
        self.phases += 1;
    }

    fn save(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(self.calls))
    }

    fn restore(&mut self, state: &dyn std::any::Any) {
        if let Some(&c) = state.downcast_ref::<usize>() {
            self.calls = c;
        }
    }

    fn weights(
        &mut self,
        iter: usize,
        _x: &[f64],
        _y: &[f64],
        m: &PlaceModel,
        _job: &Job,
    ) -> Result<Vec<f64>, Diagnostic> {
        if iter > 0 {
            self.calls += 1;
        }
        let up = 1.0 + self.calls as f64;
        Ok((0..m.net_count())
            .map(|n| if n % 3 == 0 { up } else { 1.0 })
            .collect())
    }
}

fn weighted_bits(m: &PlaceModel, map: &RouteMap, k: &GlobalKnobs) -> (Vec<u64>, usize, usize) {
    let mut env = Env {
        step: "gp".into(),
        seed: 3,
        ..Env::default()
    };
    let mut w = Steps::default();
    let r = routable(m, Init::Center, k, Some(&mut w), map, &mut env).unwrap();
    let mut out: Vec<u64> = r.x.iter().chain(&r.y).map(|v| v.to_bits()).collect();
    out.push(r.tau.to_bits());
    (out, w.calls, w.phases)
}

#[test]
fn a_weigher_runs_with_the_rounds() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 0.8);
    let k = rounds_knobs();
    let (bits, calls, phases) = weighted_bits(&m, &map, &k);
    // One phase: the passes go on from snapshots that keep the weigher's state.
    assert_eq!(phases, 1);
    assert!(calls >= 2, "{calls} updates");
    // The weights change the placement.
    let mut env = Env {
        step: "gp".into(),
        seed: 3,
        ..Env::default()
    };
    let plain = routable(&m, Init::Center, &k, None, &map, &mut env).unwrap();
    let plain: Vec<u64> = plain
        .x
        .iter()
        .chain(&plain.y)
        .map(|v| v.to_bits())
        .collect();
    assert!(bits[..plain.len()] != plain[..]);
}

#[test]
fn a_run_with_a_weigher_that_needs_no_rounds_is_the_plain_weighted_run_bit_for_bit_when_the_cells_have_no_signal_pins()
 {
    // The pause and the resume keep the weights in force: the weighted run that pauses at the
    // check overflow equals the weighted run that never pauses (no signal pins: the pin density
    // adjustment changes no size).
    let mut m = synth(3000);
    m.objs.signal_pins.fill(0);
    let map = calibrated(&m, 12, 0.8);
    let mut k = rounds_knobs();
    k.routability.target_rc = 1.0e6;
    let off = GlobalKnobs {
        routability: RoutabilityKnobs::default(),
        ..k
    };
    let mut env = Env {
        step: "gp".into(),
        seed: 3,
        ..Env::default()
    };
    let mut w = Steps::default();
    let r = global(&m, Init::Center, &off, Some(&mut w), &mut env).unwrap();
    let mut plain: Vec<u64> = r.x.iter().chain(&r.y).map(|v| v.to_bits()).collect();
    plain.push(r.tau.to_bits());
    let (bits, calls, _) = weighted_bits(&m, &map, &k);
    assert!(calls > 0);
    assert_eq!(calls, w.calls);
    assert!(bits == plain);
}

#[test]
fn the_knobs_are_checked_whenever_the_knob_is_on() {
    let m = synth(1500);
    // The stop is above the check overflow, so no round runs; a bad knob is still PLC0409.
    let mut k = rounds_knobs();
    k.overflow_stop = 0.5;
    k.routability.budget = 0.0;
    let mut env = Env::default();
    let e = global(&m, Init::Center, &k, None, &mut env).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0409");
    assert!(e.message.starts_with("budget"), "{}", e.message);
    // Off, the same values are not looked at.
    k.routability.enabled = false;
    global(&m, Init::Center, &k, None, &mut Env::default()).unwrap();
}

#[test]
fn the_ratios_are_looked_up_where_the_map_was_measured() {
    let m = synth(300);
    let n = m.objs.len();
    let first = (0..n).find(|&i| m.objs.movable[i]).unwrap();
    // Every cell at the lower-left corner, the first one at the middle.
    let (mut x, mut y) = (vec![0.0; n], vec![0.0; n]);
    for i in 0..n {
        if m.objs.movable[i] {
            x[i] = f64::from(m.region.lo.x);
            y[i] = f64::from(m.region.lo.y);
        }
    }
    let (mid_x, mid_y) = (
        f64::from(m.region.lo.x + m.region.hi.x) / 2.0,
        f64::from(m.region.lo.y + m.region.hi.y) / 2.0,
    );
    x[first] = mid_x;
    y[first] = mid_y;
    let grid = grid_of(&m, 16);
    // Only the tile of the first cell in this placement has a free track worth speaking of.
    let probe = flat(grid.clone(), 1 << 40);
    let (_, hot) = tile_of_first_cell(&m, &probe, &x, &y);
    let mut cap = vec![1_i64 << 40; grid.len()];
    cap[hot] = 64;
    let map = route_map(grid, &cap, FRAC);
    let measured = take_of(&m, &x, &y, &map).unwrap();
    let gk = GlobalKnobs {
        target_density: 0.7,
        ..GlobalKnobs::default()
    };
    let d = Density::new(&m, &filler::plan(&m, &gk).unwrap(), &gk).unwrap();
    let st = Inflation::start(n, 0, 0.7);
    let k = knobs();
    let sz = Sizing {
        m: &m,
        grid: map.grid(),
        k: &k,
        base: &d,
    };
    let (r, s) = measured.next(&sz, &st, 1e18);
    assert_eq!(r.ratio[first], knobs().ratio_max, "{s:?}");
    // The cells of the other tiles are not inflated.
    let other = (0..n).find(|&i| m.objs.movable[i] && i != first).unwrap();
    assert_eq!(r.ratio[other], 1.0);
    // The same utilisation read at the positions of another placement (every cell at the
    // corner, as the snapshot of a pause could be) gives the first cell nothing.
    let (mut sx, mut sy) = (vec![0.0; n], vec![0.0; n]);
    for i in 0..n {
        if m.objs.movable[i] {
            sx[i] = f64::from(m.region.lo.x);
            sy[i] = f64::from(m.region.lo.y);
        }
    }
    let util = util_of(&m, &x, &y, &map).unwrap();
    let (stale, _) = next_sizes(&sz, (&sx, &sy), &util, &st, 1e18);
    assert_eq!(stale.ratio[first], 1.0);
}

#[test]
fn a_pass_cut_off_by_the_iteration_limit_ends_the_run() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 0.8);
    let k = rounds_knobs();
    // Iterations to the check overflow of a plain run.
    let to_check = global(
        &m,
        Init::Center,
        &GlobalKnobs {
            overflow_stop: k.routability.check_overflow,
            routability: RoutabilityKnobs::default(),
            ..k
        },
        None,
        &mut Env::default(),
    )
    .unwrap()
    .iters;
    // The limit falls inside the second pass: it cannot reach the check overflow again.
    let limited = GlobalKnobs {
        max_iters: to_check + 1,
        ..k
    };
    let mut env = Env::default();
    let r = routable(&m, Init::Center, &limited, None, &map, &mut env).unwrap();
    let (diags, _) = env.events.take_sorted();
    let d = diags
        .iter()
        .map(|(_, _, d)| d)
        .find(|d| d.code().as_str() == "PLC0412")
        .unwrap();
    assert!(d.message.starts_with("1 inflation passes"), "{}", d.message);
    assert!(d.message.contains("ended at max_iters"), "{}", d.message);
    assert_eq!(r.iters, limited.max_iters);
    assert!(r.tau > limited.overflow_stop);
    assert!(
        diags.iter().any(|(_, _, d)| d.code().as_str() == "PLC0401"),
        "the limit is the usual warning"
    );
}

#[test]
fn a_run_that_ends_before_the_check_overflow_says_so() {
    let m = synth(500);
    let map = flat(grid_of(&m, 16), 1000);
    // No iteration is allowed, so the run ends at once above the check overflow.
    let k = GlobalKnobs {
        max_iters: 0,
        ..rounds_knobs()
    };
    let mut env = Env::default();
    routable(&m, Init::Center, &k, None, &map, &mut env).unwrap();
    let (diags, _) = env.events.take_sorted();
    let d = diags
        .iter()
        .map(|(_, _, d)| d)
        .find(|d| d.code().as_str() == "PLC0412")
        .unwrap();
    assert!(
        d.message
            .starts_with("no inflation passes: the run ended at overflow"),
        "{}",
        d.message
    );
    assert!(d.message.contains("without reaching the check overflow"));
}

/// The RC of every pass and the pass kept, from the note of the run.
fn kept_and_rcs(diags: &[Diagnostic]) -> (usize, f64, Vec<f64>) {
    let d = diags
        .iter()
        .find(|d| d.code().as_str() == "PLC0412")
        .unwrap();
    let kept = d
        .message
        .split("pass ")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let rc_kept = d
        .message
        .split("RC ")
        .nth(1)
        .unwrap()
        .split(" to ")
        .nth(1)
        .unwrap()
        .split(',')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let rcs = d
        .message
        .split("RC by pass ")
        .nth(1)
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .split(' ')
        .map(|v| v.parse().unwrap())
        .collect();
    (kept, rc_kept, rcs)
}

/// The routing cost of every pass and of the pass kept, from the note of the run.
fn kept_and_costs(diags: &[Diagnostic]) -> (u64, Vec<u64>) {
    let d = diags
        .iter()
        .find(|d| d.code().as_str() == "PLC0412")
        .unwrap();
    let kept = d
        .message
        .split("routing cost ")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let costs = d
        .message
        .split("routing cost by pass ")
        .nth(1)
        .unwrap()
        .split(' ')
        .map(|v| v.parse().unwrap())
        .collect();
    (kept, costs)
}

#[test]
fn the_pass_kept_is_the_one_with_the_lowest_routing_cost() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 1.6);
    let mut k = rounds_knobs();
    k.routability.max_rounds = 5;
    k.routability.stall_rounds = 5;
    let (_, _, diags) = run_rounds(&m, &map, &k, 2);
    let (kept, rc_kept, rcs) = kept_and_rcs(&diags);
    let (cost_kept, costs) = kept_and_costs(&diags);
    assert!(rcs.len() >= 3, "{rcs:?}");
    assert_eq!(costs.len(), rcs.len());
    // The pass kept has the lowest routing cost (the first of equal ones, whose wire may
    // differ), and its RC is the one the note gives for it.
    let best = costs.iter().copied().min().unwrap();
    assert_eq!(cost_kept, best, "{costs:?}");
    assert_eq!(costs[kept - 1], best, "{kept} {costs:?}");
    assert!((rc_kept - rcs[kept - 1]).abs() < 1e-3, "{rc_kept} {rcs:?}");
}

/// The kept state comes back: a run that goes on after its best pass ends with the sizes of that
/// pass, so its positions are those of a run that stops at the best pass. The passes of the
/// first run inflate again after the best pass (the last one was never measured), so a run
/// that left those sizes in force would end elsewhere.
#[test]
fn the_state_of_the_best_pass_comes_back_before_the_last_run() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 1.6);
    let mut found = None;
    // A run whose best pass is not its last: the cost does not fall at every pass.
    for (pass_area, stall_gain) in [
        (0.01, 0.0),
        (0.05, 0.0),
        (0.2, 0.0),
        (0.05, 0.2),
        (0.2, 0.2),
    ] {
        let mut k = rounds_knobs();
        k.routability.max_rounds = 12;
        k.routability.stall_rounds = 12;
        k.routability.stall_gain = stall_gain;
        k.routability.pass_area = pass_area;
        k.routability.ratio_max = 3.0;
        let (out, _, diags) = run_rounds(&m, &map, &k, 2);
        let (kept, _, _) = kept_and_rcs(&diags);
        let passes = passes_of(&diags);
        if kept < passes {
            found = Some((k, out, kept));
            break;
        }
    }
    let (mut k, all, kept) = found.expect("a run with a best pass before its last");
    // The same run stopped at the best pass: its passes are the first `kept` of the long run, and
    // it ends at the pass `kept` after inflating once more, so it too depends on the restore.
    k.routability.max_rounds = kept;
    let (stopped, _, diags) = run_rounds(&m, &map, &k, 2);
    assert_eq!(passes_of(&diags), kept);
    let positions = |v: &[u64]| v[..2 * m.objs.len()].to_vec();
    assert_eq!(positions(&all), positions(&stopped));
}

#[test]
fn a_pass_goes_on_from_the_check_with_the_state_of_the_start_taken_again() {
    // A pass goes on from the placement just measured, so it costs the few iterations that bring
    // the inflated cells back to the check overflow: the run is longer than the plain run by at
    // least one iteration per pass and by far less than a whole run per pass.
    let m = synth(3000);
    let map = calibrated(&m, 12, 1.6);
    let mut k = rounds_knobs();
    k.routability.max_rounds = 3;
    k.routability.stall_rounds = 5;
    let (_, iters, diags) = run_rounds(&m, &map, &k, 2);
    let passes = passes_of(&diags);
    assert!(passes >= 2, "{diags:?}");
    let plain = global(
        &m,
        Init::Center,
        &GlobalKnobs {
            routability: RoutabilityKnobs::default(),
            ..k
        },
        None,
        &mut Env::default(),
    )
    .unwrap()
    .iters;
    // A pass is at least one iteration and never a whole run.
    assert!(iters > plain + (passes - 1), "{iters} {plain} {passes}");
    assert!(iters < plain * passes, "{iters} {plain} {passes}");
}

/// The rows and the stops of `global_routable` on `m`: the log items and the result.
fn rows_of_run(
    m: &PlaceModel,
    map: &RouteMap,
    k: &GlobalKnobs,
) -> (Vec<craft_api::live::testing::Logged>, sc_place::GpResult) {
    rows_of_run_as(m, map, &GlobalKnobs { rows: true, ..*k })
}

/// [`rows_of_run`] with the knobs as given, the `rows` switch included.
fn rows_of_run_as(
    m: &PlaceModel,
    map: &RouteMap,
    k: &GlobalKnobs,
) -> (Vec<craft_api::live::testing::Logged>, sc_place::GpResult) {
    use craft_api::live::Live;
    use craft_api::live::testing::RowLog;
    let log = RowLog::default();
    let r = log.record(|| {
        let mut env = Env {
            step: "gp".into(),
            seed: 3,
            ..Env::default()
        };
        env.live = Live::for_step(
            0,
            "gp".into(),
            "place.global",
            &["density", "global"],
            &["congestion.estimate.pattern"],
            &[("global", "iterations")],
        );
        routable(m, Init::Center, k, None, map, &mut env).unwrap()
    });
    (log.items(), r)
}

/// The iterations, overflows and wirelengths (um) of the rows, and the stops.
fn split(items: &[craft_api::live::testing::Logged]) -> (Vec<(u64, f64, f64)>, Vec<String>) {
    use craft_api::live::testing::Logged;
    let (mut rows, mut stops) = (Vec::new(), Vec::new());
    for i in items {
        match i {
            Logged::Row { iter, values, .. } => rows.push((*iter, values[0], values[1])),
            Logged::Stop(c) => stops.push(c.clone()),
            Logged::Detail { .. } => {}
        }
    }
    (rows, stops)
}

#[test]
fn rows_after_a_cut_off_pass_keep_counting_up() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 0.8);
    let k = rounds_knobs();
    let to_check = global(
        &m,
        Init::Center,
        &GlobalKnobs {
            overflow_stop: k.routability.check_overflow,
            routability: RoutabilityKnobs::default(),
            ..k
        },
        None,
        &mut Env::default(),
    )
    .unwrap()
    .iters;
    // The limit falls inside the first pass.
    let limited = GlobalKnobs {
        max_iters: to_check + 5,
        ..k
    };
    let (items, r) = rows_of_run(&m, &map, &limited);
    let (rows, stops) = split(&items);
    assert_eq!(stops, ["limit"]);
    let iters: Vec<u64> = rows.iter().map(|r| r.0).collect();
    assert!(
        iters.windows(2).all(|w| w[1] > w[0]),
        "iterations go back: {iters:?}"
    );
    // The last row is the result.
    assert_eq!(rows.last().unwrap().1, r.tau);
}

#[test]
fn the_last_row_is_the_result_of_the_final_run() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 1.6);
    let mut k = rounds_knobs();
    k.routability.max_rounds = 4;
    k.routability.stall_rounds = 4;
    let (items, r) = rows_of_run(&m, &map, &k);
    let (rows, stops) = split(&items);
    assert_eq!(stops, ["overflow"]);
    let last = rows.last().unwrap();
    assert_eq!(last.1, r.tau);
    let at = sc_place::hpwl::hpwl_f64(&m, &r.x, &r.y, &m.objs.orient) / f64::from(m.dbu_per_um);
    assert!((last.2 - at).abs() <= 1e-9 * at, "{} against {at}", last.2);
}

#[test]
fn a_run_with_the_default_knobs_sends_no_rows_and_no_stop() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 0.8);
    let (items, _) = rows_of_run_as(&m, &map, &rounds_knobs());
    assert!(items.is_empty(), "rows without the knob: {items:?}");
}

fn ratios_of(diags: &[Diagnostic]) -> (String, Vec<f64>) {
    let note = diags
        .iter()
        .find(|d| d.code().as_str() == "PLC0416")
        .unwrap();
    assert_eq!(note.severity(), craft_api::diag::Severity::Note);
    let (head, tail) = note.message.rsplit_once("by pass ").unwrap();
    (
        head.to_owned(),
        tail.split(' ').map(|v| v.parse().unwrap()).collect(),
    )
}

#[test]
fn every_pass_has_a_wire_ratio_over_the_usable_capacity() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 0.8);
    let k = rounds_knobs();
    let (_, _, diags) = run_rounds(&m, &map, &k, 2);
    let passes = passes_of(&diags);
    let (head, values) = ratios_of(&diags);
    // The capacity of the map in um: one value per pass after the text "by pass".
    let usable_um = map.usable_dbu() / f64::from(m.dbu_per_um);
    assert_eq!(
        head,
        format!("wire ratio (HPWL over usable capacity of {usable_um:.0} um) ")
    );
    assert_eq!(values.len(), passes);
    assert!(
        values.iter().all(|&v| v > 0.0 && v.is_finite()),
        "{values:?}"
    );
    // A map with another usable capacity (the router's, with its reserve) divides by that one:
    // a quarter of the capacity gives four times the ratio, to the digits printed.
    let quarter = map.clone().with_usable_dbu(map.usable_dbu() / 4.0);
    let (_, _, diags4) = run_rounds(&m, &quarter, &k, 2);
    let (_, values4) = ratios_of(&diags4);
    assert_eq!(values4.len(), values.len());
    for (a, b) in values.iter().zip(&values4) {
        assert!((4.0 * a - b).abs() < 4.0e-4, "{a} {b}");
    }
}

/// A provider that gives per-layer demand at the cost of a step.
struct Stub {
    layers: sc_grid::congestion::LayerDetail,
    cost: sc_grid::congestion::CostClass,
}

impl sc_grid::congestion::CongestionEstimator for Stub {
    fn meta(&self) -> sc_grid::congestion::EstimatorMeta {
        sc_grid::congestion::EstimatorMeta {
            id: "stub",
            layers: self.layers,
            update: sc_grid::congestion::UpdateKind::Rebuild,
            cost: self.cost,
            phase: "congestion.estimate.pattern",
        }
    }
    fn update(
        &mut self,
        _: &dyn sc_grid::congestion::PlacedView,
        _: sc_grid::congestion::DirtySet<'_>,
        _: &ResourceModel,
        _: &Job,
    ) -> Result<sc_grid::congestion::Changed, craft_api::diag::Diagnostic> {
        unreachable!("refused before any update")
    }
    fn demand(&self) -> &dyn sc_grid::congestion::DemandView {
        &sc_grid::congestion::NoDemand
    }
    fn state_digest(&self) -> [u8; 32] {
        [0; 32]
    }
}

#[test]
fn the_passes_refuse_a_provider_that_costs_more_than_a_loop_can_afford() {
    use sc_grid::congestion::{CostClass, LayerDetail};
    let map = flat(grid_of(&synth(300), 16), 1000);
    for (layers, cost, what) in [
        (
            LayerDetail::PerLayer,
            CostClass::PerStep,
            "gives PerLayer demand at cost PerStep",
        ),
        (
            LayerDetail::Summed,
            CostClass::InLoop,
            "gives Summed demand at cost InLoop",
        ),
        (
            LayerDetail::PerLayer,
            CostClass::SignOff,
            "gives PerLayer demand at cost SignOff",
        ),
    ] {
        let mut est = Stub { layers, cost };
        let mut prov = fixed(&map, &mut est);
        let e = Route::new(&mut prov).err().expect("refused");
        assert_eq!(e.code().as_str(), "PLC0417");
        let want = format!(
            "the estimator `stub` {what} and the routability passes need PerLayer demand at cost InLoop or below"
        );
        assert!(e.message.contains(&want), "{}", e.message);
    }
    // A per-layer provider at the cost of a loop is accepted.
    let mut ok = Stub {
        layers: LayerDetail::PerLayer,
        cost: CostClass::InLoop,
    };
    let mut prov = fixed(&map, &mut ok);
    assert!(Route::new(&mut prov).is_ok());
}

#[test]
fn a_pin_outside_the_grid_is_plc0904_with_its_object_through_the_passes() {
    let m = synth(300);
    // A grid over the lower-left quarter of the die: pins lie outside it.
    let r = m.region;
    let part = craft_core::geom::Rect::new(
        r.lo,
        craft_core::geom::Point {
            x: r.lo.x + (r.hi.x - r.lo.x) / 4,
            y: r.lo.y + (r.hi.y - r.lo.y) / 4,
        },
    );
    let map = flat(TileGrid::new(part, 16, 16).unwrap(), 1000);
    let (x, y): (Vec<f64>, Vec<f64>) = (0..m.objs.len())
        .map(|i| (f64::from(m.objs.at[i].x), f64::from(m.objs.at[i].y)))
        .unzip();
    let e = util_of(&m, &x, &y, &map).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0904");
    assert!(e.message.contains("; first: a pin of "), "{}", e.message);
    // A grid that is not uniform is PLC0906.
    let g = TileGrid::from_edges(&[0, 10, 15, 30], &[0, 10]).unwrap();
    let e = util_of(&m, &x, &y, &flat(g, 1000)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0906");
}

#[test]
fn a_run_with_pins_and_no_pass_still_has_the_adjusted_sizes_and_says_so() {
    use sc_place::gp::pin_density::{adjust, sizes};
    let m = synth(3000);
    let map = calibrated(&m, 12, 0.8);
    let mut k = rounds_knobs();
    k.routability.target_rc = 1.0e6;
    let off = GlobalKnobs {
        routability: RoutabilityKnobs::default(),
        ..k
    };
    // The sizes the density model takes are the adjusted ones, not the true ones.
    let grown = sizes(&m, &k);
    let truth = sizes(&m, &off);
    assert_ne!(grown, truth, "the cells have signal pins");
    let (bits, _, diags) = run_rounds(&m, &map, &k, 2);
    let note = diags
        .iter()
        .find(|d| d.code().as_str() == "PLC0412")
        .unwrap();
    assert!(note.message.contains("ended at target"), "{}", note.message);
    // The adjustment note is raised although no pass inflated a cell, with the numbers of the rule.
    let a = adjust(&m, &k);
    assert!(
        a.skipped.is_none() && a.cells > 0 && a.added != 0.0,
        "{} {}",
        a.cells,
        a.added
    );
    let want = format!(
        "{} cells changed size, {:.2} percent of the movable area added",
        a.cells,
        100.0 * a.added / a.movable
    );
    let got = diags
        .iter()
        .find(|d| d.code().as_str() == "PLC0414")
        .unwrap_or_else(|| panic!("no PLC0414 in {diags:?}"));
    assert_eq!(got.message, want);
    // The run is not the plain run: the plain run has the true sizes.
    let plain = run_at(2, || {
        let mut env = Env {
            step: "gp".into(),
            seed: 3,
            ..Env::default()
        };
        let r = global(&m, Init::Center, &off, None, &mut env).unwrap();
        r.x.iter()
            .chain(&r.y)
            .map(|v| v.to_bits())
            .collect::<Vec<u64>>()
    })
    .unwrap();
    assert!(bits[..plain.len()] != plain[..]);
}

fn weighted(shape: &[f64], cover: &[f64]) -> f64 {
    shape.iter().zip(cover).map(|(s, c)| s * c).sum()
}

#[test]
fn the_raise_follows_the_room_of_each_bin_and_keeps_the_covered_mean() {
    // Bin 0 is lowered to 0.5. The free bins have the rooms 0.8, 0.4 and 0.2 (and one has no
    // cover): the raise of a bin is `k * room` with `k` such that the covered sum is kept, here
    // `0.5 / (0.8 + 0.4 + 0.2) = 0.5 / 1.4`.
    let lower = [0.5, 1.0, 1.0, 1.0, 1.0];
    let room = [0.0, 0.8, 0.4, 0.2, 0.9];
    let cover = [1.0, 1.0, 1.0, 1.0, 0.0];
    let s = bin_shape(&lower, &room, &cover, 2.0);
    let k = 0.5 / 1.4;
    assert_eq!(s[0], 0.5);
    for (i, r) in [(1, 0.8), (2, 0.4), (3, 0.2)] {
        assert!((s[i] - (1.0 + k * r)).abs() < 1e-9, "{i}: {}", s[i]);
    }
    assert!((weighted(&s, &cover) - weighted(&[1.0; 5], &cover)).abs() < 1e-9);
    // A bin with more room rises more.
    assert!(s[1] > s[2] && s[2] > s[3] && s[3] > 1.0);
    // The same room in every bin is the common raise.
    let flat = bin_shape(&lower, &[0.5; 5], &cover, 2.0);
    assert!((flat[1] - flat[2]).abs() < 1e-9 && (flat[1] - (1.0 + 0.5 / 3.0)).abs() < 1e-9);
}

#[test]
fn the_raise_stops_at_the_cap_bin_by_bin_and_cuts_the_lowering_to_what_the_rest_can_take() {
    let cover = [1.0, 1.0, 1.0];
    // Rooms 0.8 and 0.2, the cap 1.1 (a raise of 0.1 at most). The deficit 0.14 needs
    // `min(0.1, 0.8 k) + min(0.1, 0.2 k) = 0.14`: the first bin is at the cap from k = 0.125, so
    // `0.1 + 0.2 k = 0.14` and `k = 0.2`: the rises are 0.1 and 0.04.
    let s = bin_shape(&[0.86, 1.0, 1.0], &[0.0, 0.8, 0.2], &cover, 1.1);
    assert_eq!(s[0], 0.86);
    assert!(
        (s[1] - 1.1).abs() < 1e-9 && (s[2] - 1.04).abs() < 1e-9,
        "{s:?}"
    );
    assert!((weighted(&s, &cover) - 3.0).abs() < 1e-9);
    // The deficit 0.6 is more than both can take (0.2): all are at the cap and the lowering is
    // cut by one factor, 0.2 / 0.6, to 1 - 0.6 / 3 = 0.8.
    let s = bin_shape(&[0.4, 1.0, 1.0], &[0.0, 0.8, 0.2], &cover, 1.1);
    assert!(
        (s[1] - 1.1).abs() < 1e-9 && (s[2] - 1.1).abs() < 1e-9,
        "{s:?}"
    );
    assert!((s[0] - 0.8).abs() < 1e-9, "{s:?}");
    assert!((weighted(&s, &cover) - 3.0).abs() < 1e-9);
    // Nothing lowered, nothing free to rise, or no room under the cap: the same target everywhere.
    let one = [1.0, 1.0];
    assert_eq!(bin_shape(&[1.0, 1.0], &one, &one, 1.2), [] as [f64; 0]);
    assert_eq!(bin_shape(&[0.5, 0.5], &one, &one, 1.2), [] as [f64; 0]);
    assert_eq!(bin_shape(&[0.4, 1.0], &one, &one, 1.0), [] as [f64; 0]);
}

#[test]
fn a_shape_moves_the_charge_of_the_density_model() {
    let m = synth(500);
    let gk = GlobalKnobs {
        target_density: 0.7,
        ..GlobalKnobs::default()
    };
    let plan = filler::plan(&m, &gk).unwrap();
    let mut d = Density::new(&m, &plan, &gk).unwrap();
    let flat = d.fixed_density();
    let n = d.bins() * d.bins();
    // All ones is the flat model.
    d.set_shape(&vec![1.0; n]);
    for (a, b) in d.fixed_density().iter().zip(&flat) {
        assert!((a - b).abs() < 1e-8, "{a} {b}");
    }
    // The first bin is lowered to 0.5 of the target and the rest raised: the fixed charge of a
    // covered bin is rho_t (s_max - s_b c_b), so the lowered bin holds more of it.
    let cover = d.cover();
    let mut s = vec![1.2; n];
    s[0] = 0.5;
    d.set_shape(&s);
    let f = d.fixed_density();
    let want = 0.7 * (1.2 - 0.5 * cover[0]);
    assert!((f[0] - want).abs() < 1e-8, "{} {want}", f[0]);
    let want1 = 0.7 * (1.2 - 1.2 * cover[1]);
    assert!((f[1] - want1).abs() < 1e-8, "{} {want1}", f[1]);
    d.set_shape(&[]);
    assert_eq!(d.shape(), [] as [f64; 0]);
    assert_eq!(d.fixed_density(), flat);
}

#[test]
fn bins_under_a_tile_at_the_use_bar_take_the_hot_target_and_the_others_rise() {
    let h = hand();
    // The home tile is exactly at the bar, every other tile below it.
    let u = h.util(0.3, &[(HOME, HOT_USE)]);
    let (st, _) = h.next(&u, &h.state(), 1e18);
    let n = h.d.bins() * h.d.bins();
    assert_eq!(st.shape.len(), n);
    let g = h.map.grid();
    let (xs, ys) = (g.x_span(HOME.0), g.y_span(HOME.1));
    let cover = h.d.cover();
    let mut hot = 0;
    for b in 0..n {
        let (cx, cy) = h.d.bin_centre(b);
        let inside = cx >= f64::from(xs.0)
            && cx < f64::from(xs.1)
            && cy >= f64::from(ys.0)
            && cy < f64::from(ys.1);
        if inside {
            hot += 1;
            assert!(
                (st.shape[b] - HOT_TARGET / st.target).abs() < 1e-12,
                "{b}: {}",
                st.shape[b]
            );
        } else {
            assert!(st.shape[b] > 1.0, "{b}: {}", st.shape[b]);
            assert!(st.shape[b] <= TARGET_CAP / st.target + 1e-12, "{b}");
        }
    }
    assert!(hot > 0, "the home tile holds a bin centre");
    // The covered mean of the target is kept.
    let kept: f64 = st.shape.iter().zip(&cover).map(|(s, c)| s * c).sum();
    let all: f64 = cover.iter().sum();
    assert!((kept - all).abs() < 1e-9 * all, "{kept} {all}");
    // The raise follows the room of the tile under each bin: with the use 0.7 in the tiles of the
    // first half of the columns and 0.2 in the others, the bins over the first take less.
    let g = h.map.grid();
    let mut set = vec![(HOME, HOT_USE)];
    for i in 0..g.axis()[0].n() / 2 {
        for j in 0..g.axis()[1].n() {
            if (i, j) != HOME {
                set.push(((i, j), 0.7));
            }
        }
    }
    let (rooms, _) = h.next(&h.util(0.2, &set), &h.state(), 1e18);
    let free: Vec<f64> = rooms.shape.iter().copied().filter(|&v| v > 1.0).collect();
    let (lo, hi) = free
        .iter()
        .fold((f64::MAX, 0.0_f64), |(l, u), &v| (l.min(v), u.max(v)));
    assert!(hi > lo + 1e-6, "the raise differs between bins: {lo} {hi}");
    // Just below the bar nothing is lowered.
    let u = h.util(0.3, &[(HOME, HOT_USE - 1e-9)]);
    let (cool, _) = h.next(&u, &h.state(), 1e18);
    assert_eq!(cool.shape, [] as [f64; 0]);
}

#[test]
fn a_changed_shape_is_work_when_no_cell_asks_for_area() {
    let h = hand();
    let st = h.state();
    // Every tile is below use 1, so no cell has a congestion and none asks for area; the home
    // tile is above the bar, so the shape is new.
    let (hot, r) = h.next(&h.util(0.3, &[(HOME, 0.9)]), &st, 1e18);
    assert_eq!((r.wanted, r.freed), (0.0, 0.0));
    assert_ne!(hot.shape, [] as [f64; 0]);
    assert!(!is_idle(&r, &st, &hot), "a new shape is work");
    // The same map again with that shape in force: nothing changes.
    let (again, r2) = h.next(&h.util(0.3, &[(HOME, 0.9)]), &hot, 1e18);
    assert!(is_idle(&r2, &hot, &again));
    // No tile at the bar, no shape and none before: idle.
    let (cool, r3) = h.next(&h.util(0.3, &[]), &st, 1e18);
    assert!(cool.shape.is_empty() && is_idle(&r3, &st, &cool));
    // A cell that asks for area is work whatever the shape.
    let (grow, r4) = h.next(&h.util(0.3, &[(HOME, 2.0)]), &st, 1e18);
    assert!(r4.wanted > 0.0 && !is_idle(&r4, &st, &grow));
}

#[test]
fn going_back_to_a_pass_brings_back_its_shape_sizes_and_target() {
    let mut h = hand();
    let st = h.state();
    // Two passes with other shapes, fillers and targets.
    let n = h.d.bins() * h.d.bins();
    let mut a = st.clone();
    a.shape = vec![1.0; n];
    a.shape[0] = 0.5;
    a.fillers = st.fillers - 1;
    a.target = 0.8;
    let mut b = st.clone();
    b.shape = vec![1.0; n];
    b.shape[1] = 0.5;
    b.target = 0.85;
    apply(&mut h.d, &h.m, &b);
    assert_eq!(h.d.shape(), &b.shape[..]);
    // The best pass is the first one: its shape, its fillers and its target come back.
    apply(&mut h.d, &h.m, &a);
    assert_eq!(h.d.shape(), &a.shape[..]);
    assert_eq!(h.d.fillers().1, a.fillers);
    assert_eq!(h.d.target(), a.target);
    // And the state before the first pass has no shape.
    apply(&mut h.d, &h.m, &st);
    assert_eq!(h.d.shape(), [] as [f64; 0]);
}

/// A mixed-size design whose macros are fixed where the first placement left them: the macro
/// nodes are terminals with places on rows and sites, spread over the core.
fn fixed_macros(n: usize, macros: usize) -> PlaceModel {
    let mut parts = common::synthetic_mixed(n, macros, 11);
    let side: i32 = parts
        .scl
        .lines()
        .find_map(|l| l.trim().strip_prefix("SubrowOrigin : 0 NumSites :"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let macro_index = |name: &str| name.strip_prefix('m').and_then(|k| k.parse::<usize>().ok());
    let mut nodes = String::new();
    for l in parts.nodes.lines() {
        let name = l.split_whitespace().next().unwrap_or("");
        nodes.push_str(l);
        if macro_index(name).is_some() {
            nodes.push_str("\tterminal");
        }
        nodes.push('\n');
    }
    let nodes = nodes.replace(
        "NumTerminals : 16",
        &format!("NumTerminals : {}", 16 + macros),
    );
    let mut pl = String::new();
    for l in parts.pl.lines() {
        let name = l.split_whitespace().next().unwrap_or("");
        if let Some(k) = macro_index(name) {
            let k = i32::try_from(k).unwrap();
            let x = 4 + (k % 2) * (side / 2);
            let y = 8 + (k / 2) * (side / 4);
            writeln!(pl, "{name} {x} {} : N /FIXED", y - y % 4).unwrap();
        } else {
            pl.push_str(l);
            pl.push('\n');
        }
    }
    parts.nodes = nodes;
    parts.pl = pl;
    model(&design(&parts)).0
}

#[test]
fn the_passes_run_among_fixed_macros_and_inflate_standard_cells_only() {
    let m = fixed_macros(3000, 4);
    // `multi_row` is for movable objects only: a fixed macro is a fixed object taller than a row.
    let tall: Vec<usize> = (0..m.objs.len())
        .filter(|&i| m.objs.size(i, m.objs.orient[i]).1 > m.rows.height)
        .collect();
    assert_eq!(tall.len(), 4);
    assert!(
        tall.iter()
            .all(|&i| !m.objs.movable[i] && !m.objs.multi_row[i])
    );
    let map = calibrated(&m, 12, 0.8);
    let k = rounds_knobs();
    let (_, iters, diags) = run_rounds(&m, &map, &k, 2);
    assert!(iters > 10);
    assert!(passes_of(&diags) >= 2, "{diags:?}");
    assert!(added_percent(&diags) > 0.0, "{diags:?}");
    assert!(diags.iter().all(|d| d.code().as_str() != "PLC0410"));
    // The macros stay where they are.
    let r = run_at(2, || {
        let mut env = Env {
            step: "gp".into(),
            seed: 3,
            ..Env::default()
        };
        routable(&m, Init::Center, &k, None, &map, &mut env).unwrap()
    })
    .unwrap();
    for &i in &tall {
        assert_eq!(r.x[i], f64::from(m.objs.at[i].x));
        assert_eq!(r.y[i], f64::from(m.objs.at[i].y));
    }
}

#[test]
fn passes_among_fixed_macros_do_not_depend_on_the_thread_count() {
    let m = fixed_macros(3000, 4);
    let map = calibrated(&m, 12, 0.8);
    let k = rounds_knobs();
    let one = run_rounds(&m, &map, &k, 1);
    assert!(passes_of(&one.2) >= 2);
    assert!(one.0 == run_rounds(&m, &map, &k, 8).0, "8 threads");
}

#[test]
fn passes_with_a_movable_macro_are_plc0410() {
    let m = model(&design(&common::synthetic_mixed(500, 4, 3))).0;
    let map = flat(grid_of(&m, 12), 1 << 20);
    let mut env = Env::default();
    let e = routable(&m, Init::Center, &rounds_knobs(), None, &map, &mut env).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0410");
}
