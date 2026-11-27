//! Routability-driven placement: the inflation rule, the rationing, the density model under
//! inflation and the passes of `global_routable`.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::manual_assert_eq,
    clippy::many_single_char_names,
    reason = "tests; hand values compared exactly, bit vectors compared without printing"
)]

use crate::common;

use common::{design, model, synthetic};
use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_grid::TileGrid;
use sc_grid::resource::ResourceModel;
use sc_grid::rudy::RudyEstimator;
use sc_kernel::{Env, Job, run_at};
use sc_place::gp::filler;
use sc_place::gp::routability::{Measured, congestion, next_ratios, utilisation};
use sc_place::knobs::{GlobalKnobs, RoutabilityKnobs};
use sc_place::rudy::{DEMAND_FRAC_BITS, rudy};
use sc_place::{Density, GpState, Init, NetWeigher, PlaceModel, Route, global, global_routable};

/// The model the passes read, from the free track length of each tile.
type RouteMap = ResourceModel;

fn route_map(grid: TileGrid, cap: Vec<i64>, frac: u32) -> ResourceModel {
    ResourceModel::summed(grid, cap, frac).unwrap()
}

/// `utilisation` with the provider `rudy`.
fn util_of(
    m: &PlaceModel,
    x: &[f64],
    y: &[f64],
    map: &ResourceModel,
    scale: f64,
) -> Result<Vec<f64>, sc_api::diag::Diagnostic> {
    let mut est = RudyEstimator::new();
    let mut route = Route::new(map, &mut est)?;
    utilisation(m, x, y, &mut route, &Job::new(None), scale)
}

/// `Measured::take` with the provider `rudy`.
fn take_of(
    m: &PlaceModel,
    x: &[f64],
    y: &[f64],
    map: &ResourceModel,
    scale: f64,
) -> Result<Measured, sc_api::diag::Diagnostic> {
    let mut est = RudyEstimator::new();
    let mut route = Route::new(map, &mut est)?;
    Measured::take(m, x, y, &mut route, &Job::new(None), scale)
}

/// `global_routable` with the provider `rudy`.
fn routable(
    m: &PlaceModel,
    init: Init,
    k: &GlobalKnobs,
    w: Option<&mut dyn NetWeigher>,
    map: &ResourceModel,
    env: &mut sc_kernel::Env,
) -> Result<sc_place::GpResult, sc_api::diag::Diagnostic> {
    let mut est = RudyEstimator::new();
    let mut route = Route::new(map, &mut est)?;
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
    route_map(grid, vec![per_tile; n], FRAC)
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

fn cells_at_origin(m: &PlaceModel) -> (Vec<f64>, Vec<f64>) {
    (vec![0.0; m.objs.len()], vec![0.0; m.objs.len()])
}

#[test]
fn the_ratio_is_the_utilisation_over_the_floor_to_the_exponent_and_capped() {
    let m = synth(200);
    let map = flat(grid_of(&m, 16), 1000);
    let (x, y) = cells_at_origin(&m);
    let prev = vec![1.0; m.objs.len()];
    let (first, t) = tile_of_first_cell(&m, &map, &x, &y);
    let mut util = vec![0.0; map.grid().len()];
    let k = knobs();
    // 1.2 / 0.95 squared.
    util[t] = 1.2;
    let (r, _) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, 1e18, None);
    let want = (1.2_f64 / 0.95).powf(2.0);
    assert!((r[first] - want).abs() < 1e-12, "{} {want}", r[first]);
    // Below the floor: no change. Fixed objects never change.
    util[t] = 0.9;
    let (r, s) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, 1e18, None);
    assert!(r.iter().all(|&v| v == 1.0));
    assert_eq!(s.added, 0.0);
    // 1.9 / 0.95 squared is 4: capped at max_ratio 3.
    util[t] = 1.9;
    let (r, s) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, 1e18, None);
    assert_eq!(r[first], 3.0);
    assert_eq!(s.max, 3.0);
    let fixed = (0..m.objs.len()).find(|&i| !m.objs.movable[i]).unwrap();
    assert_eq!(r[fixed], 1.0);
}

#[test]
fn ratios_accumulate_over_passes_and_the_cap_is_per_pass() {
    let m = synth(200);
    let map = flat(grid_of(&m, 16), 1000);
    let (x, y) = cells_at_origin(&m);
    let (first, t) = tile_of_first_cell(&m, &map, &x, &y);
    let mut util = vec![0.0; map.grid().len()];
    util[t] = 1.2;
    let k = knobs();
    let mut prev = vec![1.0; m.objs.len()];
    prev[first] = 1.5;
    let (r, _) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, 1e18, None);
    let dr = (1.2_f64 / 0.95).powf(2.0);
    assert!((r[first] - 1.5 * dr).abs() < 1e-12, "{}", r[first]);
    // A cell out of the hot tiles keeps its earlier ratio.
    let other = (0..m.objs.len())
        .find(|&i| m.objs.movable[i] && i != first)
        .unwrap();
    let mut prev = vec![1.0; m.objs.len()];
    prev[other] = 1.7;
    let none = vec![0.0; map.grid().len()];
    let (r, _) = next_ratios(&m, (&x, &y), &none, &map, &prev, &k, 1e18, None);
    assert_eq!(r[other], 1.7);
    // The cap is on the ratio of one pass, not on the accumulated one.
    util[t] = 1.9;
    prev[first] = 2.0;
    let (r, _) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, 1e18, None);
    assert_eq!(r[first], 6.0);
}

#[test]
fn the_added_area_is_rationed_by_one_factor() {
    let m = synth(200);
    let map = flat(grid_of(&m, 16), 1000);
    let (x, y) = cells_at_origin(&m);
    let prev = vec![1.0; m.objs.len()];
    let mut util = vec![0.0; map.grid().len()];
    let (_, t) = tile_of_first_cell(&m, &map, &x, &y);
    util[t] = 1.9;
    let k = knobs();
    let (full, s) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, 1e18, None);
    assert_eq!(s.scale, 1.0);
    let total = s.added;
    assert!(total > 0.0);
    let (half, s2) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, total / 2.0, None);
    assert!((s2.scale - 0.5).abs() < 1e-12, "{}", s2.scale);
    assert!((s2.added - total / 2.0).abs() < total * 1e-9);
    // The excess of every ratio is halved, not the ratios.
    for i in 0..full.len() {
        assert!((half[i] - 1.0 - (full[i] - 1.0) / 2.0).abs() < 1e-12);
    }
    assert_eq!(s2.max, 2.0);
}

#[test]
fn rc_is_the_mean_of_the_four_ace_shares() {
    let m = synth(200);
    // 200 tiles with free tracks: the 0.5 percent is 1 tile, the 1 percent is 2 tiles.
    let g = TileGrid::new(
        sc_core::geom::Rect::new(
            sc_core::geom::Point { x: 0, y: 0 },
            sc_core::geom::Point { x: 200, y: 1 },
        ),
        1,
        1,
    )
    .unwrap();
    let mut cap = vec![10; g.len()];
    cap[0] = 0;
    let map = route_map(g, cap, FRAC);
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
fn utilisation_is_rudy_over_capacity_times_the_scale() {
    let m = synth(300);
    let g = grid_of(&m, 16);
    let (x, y): (Vec<f64>, Vec<f64>) = {
        let s = GpState::new(&m, 0);
        (s.x, s.y)
    };
    let cap = 1 << 20;
    let map = flat(g, cap);
    let u1 = util_of(&m, &x, &y, &map, 1.0).unwrap();
    let u2 = util_of(&m, &x, &y, &map, 1.6).unwrap();
    let pos = m.objs.at.clone();
    let d = rudy(&m, &pos, &m.objs.orient, map.grid()).unwrap();
    let t = (0..u1.len()).max_by_key(|&t| d.demand[t]).unwrap();
    let want = (d.demand[t] as f64 / f64::from(1_u32 << DEMAND_FRAC_BITS))
        / (cap as f64 / f64::from(1_u32 << FRAC));
    assert!(
        (u1[t] - want).abs() < 1e-12 * want.max(1.0),
        "{} {want}",
        u1[t]
    );
    assert!((u2[t] - 1.6 * want).abs() < 1e-9 * want.max(1.0));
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
    d.set_target(&m, 0.8);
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
                sc_core::geom::Point {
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
            min_congestion: 0.6,
            rudy_scale: 1.0,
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
    assert_eq!(
        diags
            .iter()
            .filter(|d| d.code().as_str() == "PLC0411")
            .count(),
        1,
        "the calibration note comes once per run: {diags:?}"
    );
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
    let (d, _) = e2.events.take_sorted();
    assert!(d.iter().all(|(_, _, d)| d.code().as_str() != "PLC0411"));
}

#[test]
fn a_run_that_needs_no_rounds_is_the_plain_run_bit_for_bit() {
    // The run pauses at the snapshot and at the check overflow, finds RC at the target and goes
    // on from the same iteration: positions, iteration count and every metric equal the plain run's.
    let m = synth(3000);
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
    assert!(rows.len() >= 13, "every knob of the rule is listed");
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
            "snapshot_overflow" => k.snapshot_overflow,
            "check_overflow" => k.check_overflow,
            "max_density" => k.max_density,
            "target_rc" => k.target_rc,
            "coef" => k.coef,
            "max_ratio" => k.max_ratio,
            "min_congestion" => k.min_congestion,
            "budget" => k.budget,
            "budget_passes" => k.budget_passes as f64,
            "stall_gain" => k.stall_gain,
            "stall_rounds" => k.stall_rounds as f64,
            "max_rounds" => k.max_rounds as f64,
            "rudy_scale" => k.rudy_scale,
            other => panic!("{other} is not mapped"),
        };
        assert_eq!(got, want, "engine default of {name}");
        let def = defs
            .iter()
            .find(|d| d.name == format!("place.routability.{name}"))
            .unwrap();
        let reg = match def.default.clone() {
            sc_api::knob::KnobValue::Float(v) => v,
            sc_api::knob::KnobValue::Int(v) => v as f64,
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

/// A tile with a blockage at or above the ignore ratio, or without a movable cell centre, is not
/// scored: it has no utilisation and is left out of RC.
#[test]
fn tiles_without_a_cell_or_with_a_heavy_blockage_are_not_scored() {
    use sc_place::gp::routability::NOT_SCORED;
    let m = synth(300);
    let g = grid_of(&m, 16);
    let (x, y): (Vec<f64>, Vec<f64>) = {
        let s = GpState::new(&m, 0);
        (s.x, s.y)
    };
    let n = g.len();
    let cap = vec![1 << 20; n];
    let open = route_map(g.clone(), cap.clone(), FRAC);
    let base = util_of(&m, &x, &y, &open, 1.0).unwrap();
    let held: Vec<usize> = (0..n).filter(|&t| base[t] != NOT_SCORED).collect();
    assert!(
        !held.is_empty() && held.len() < n,
        "some tiles hold a cell, some do not"
    );
    let t = held[0];
    let mut free = cap.clone();
    free[t] = (cap[t] as f64 * 0.15) as i64;
    let heavy = route_map(g.clone(), free.clone(), FRAC)
        .with_nominal(cap.clone())
        .unwrap();
    assert_eq!(util_of(&m, &x, &y, &heavy, 1.0).unwrap()[t], NOT_SCORED);
    free[t] = (cap[t] as f64 * 0.25) as i64;
    let light = route_map(g, free, FRAC).with_nominal(cap).unwrap();
    let u = util_of(&m, &x, &y, &light, 1.0).unwrap();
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
        ("max_ratio", |k| k.max_ratio = 0.5),
        ("rudy_scale", |k| k.rudy_scale = f64::NAN),
        ("stall_rounds", |k| k.stall_rounds = 0),
        ("budget_passes", |k| k.budget_passes = 0),
        ("snapshot_overflow", |k| k.snapshot_overflow = 0.2),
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
fn a_run_with_a_weigher_that_needs_no_rounds_is_the_plain_weighted_run_bit_for_bit() {
    // The pause and the resume keep the weights in force: the weighted run that pauses at the
    // check overflow equals the weighted run that never pauses.
    let m = synth(3000);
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
    cap[hot] = 1;
    let map = route_map(grid, cap, FRAC);
    let measured = take_of(&m, &x, &y, &map, 1.0).unwrap();
    let prev = vec![1.0; n];
    let (r, s) = measured.ratios(&m, &map, &prev, &knobs(), 1e18, None);
    assert_eq!(r[first], 3.0, "{s:?}");
    // The cells of the other tiles are not inflated.
    let other = (0..n).find(|&i| m.objs.movable[i] && i != first).unwrap();
    assert_eq!(r[other], 1.0);
    // The same utilisation read at the positions of another placement (every cell at the
    // corner, as the snapshot of a pause could be) gives the first cell nothing.
    let (mut sx, mut sy) = (vec![0.0; n], vec![0.0; n]);
    for i in 0..n {
        if m.objs.movable[i] {
            sx[i] = f64::from(m.region.lo.x);
            sy[i] = f64::from(m.region.lo.y);
        }
    }
    let util = util_of(&m, &x, &y, &map, 1.0).unwrap();
    let (stale, _) = next_ratios(&m, (&sx, &sy), &util, &map, &prev, &knobs(), 1e18, None);
    assert_eq!(stale[first], 1.0);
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
    // The limit falls inside the first pass: it cannot reach the check overflow again.
    let limited = GlobalKnobs {
        max_iters: to_check + 5,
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
    assert!(diags.iter().all(|(_, _, d)| d.code().as_str() != "PLC0411"));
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
        .split(' ')
        .map(|v| v.parse().unwrap())
        .collect();
    (kept, rc_kept, rcs)
}

#[test]
fn the_sizes_kept_are_those_of_the_pass_with_the_lowest_rc() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 1.6);
    let mut k = rounds_knobs();
    k.routability.max_rounds = 5;
    k.routability.stall_rounds = 5;
    let (_, _, diags) = run_rounds(&m, &map, &k, 2);
    let (kept, rc_kept, rcs) = kept_and_rcs(&diags);
    assert!(rcs.len() >= 3, "{rcs:?}");
    let best = rcs.iter().copied().fold(f64::INFINITY, f64::min);
    // The first lowest, to three decimals as the note writes it.
    assert!((rc_kept - best).abs() < 1e-3, "{rc_kept} {best} {rcs:?}");
    assert_eq!(
        kept,
        1 + rcs.iter().position(|&v| (v - best).abs() < 1e-9).unwrap()
    );
    let _ = (congestion, Measured::take);
}

#[test]
fn a_pass_starts_from_the_snapshot_not_from_the_check() {
    // Every pass runs from the snapshot at 0.6 to the check at 0.3 again, so the iteration
    // numbers of the metrics of the passes repeat the iterations of the first one in length:
    // the run is as many iterations longer than the plain run as its passes ran.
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
    // A pass is at least the iterations from 0.6 to 0.3 (never zero, never a whole run).
    assert!(iters > plain + (passes - 1), "{iters} {plain} {passes}");
    assert!(iters < plain * passes, "{iters} {plain} {passes}");
}

/// The rows and the stops of `global_routable` on `m`: the log items and the result.
fn rows_of_run(
    m: &PlaceModel,
    map: &RouteMap,
    k: &GlobalKnobs,
) -> (Vec<sc_api::live::testing::Logged>, sc_place::GpResult) {
    rows_of_run_as(m, map, &GlobalKnobs { rows: true, ..*k })
}

/// [`rows_of_run`] with the knobs as given, the `rows` switch included.
fn rows_of_run_as(
    m: &PlaceModel,
    map: &RouteMap,
    k: &GlobalKnobs,
) -> (Vec<sc_api::live::testing::Logged>, sc_place::GpResult) {
    use sc_api::live::Live;
    use sc_api::live::testing::RowLog;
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
            &["congestion.estimate.rudy"],
            &[("global", "iterations")],
        );
        routable(m, Init::Center, k, None, map, &mut env).unwrap()
    });
    (log.items(), r)
}

/// The iterations, overflows and wirelengths (um) of the rows, and the stops.
fn split(items: &[sc_api::live::testing::Logged]) -> (Vec<(u64, f64, f64)>, Vec<String>) {
    use sc_api::live::testing::Logged;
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
    assert_eq!(note.severity(), sc_api::diag::Severity::Note);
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
    ) -> Result<sc_grid::congestion::Changed, sc_api::diag::Diagnostic> {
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
            CostClass::SignOff,
            "gives Summed demand at cost SignOff",
        ),
    ] {
        let mut est = Stub { layers, cost };
        let e = Route::new(&map, &mut est).err().expect("refused");
        assert_eq!(e.code().as_str(), "PLC0417");
        let want = format!(
            "the estimator `stub` {what} and the routability passes need Summed demand at cost InLoop or below"
        );
        assert!(e.message.contains(&want), "{}", e.message);
    }
    // A per-layer provider at the cost of a loop is read by summing its layers.
    for layers in [LayerDetail::Summed, LayerDetail::PerLayer] {
        let mut ok = Stub {
            layers,
            cost: CostClass::InLoop,
        };
        assert!(Route::new(&map, &mut ok).is_ok());
    }
}

#[test]
fn a_pin_outside_the_grid_is_plc0904_with_its_object_through_the_passes() {
    let m = synth(300);
    // A grid over the lower-left quarter of the die: pins lie outside it.
    let r = m.region;
    let part = sc_core::geom::Rect::new(
        r.lo,
        sc_core::geom::Point {
            x: r.lo.x + (r.hi.x - r.lo.x) / 4,
            y: r.lo.y + (r.hi.y - r.lo.y) / 4,
        },
    );
    let map = flat(TileGrid::new(part, 16, 16).unwrap(), 1000);
    let (x, y): (Vec<f64>, Vec<f64>) = (0..m.objs.len())
        .map(|i| (f64::from(m.objs.at[i].x), f64::from(m.objs.at[i].y)))
        .unzip();
    let e = util_of(&m, &x, &y, &map, 1.0).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0904");
    assert!(e.message.contains("; first: a pin of "), "{}", e.message);
    // A grid that is not uniform is PLC0906.
    let g = TileGrid::from_edges(&[0, 10, 15, 30], &[0, 10]).unwrap();
    let e = util_of(&m, &x, &y, &flat(g, 1000), 1.0).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0906");
}
