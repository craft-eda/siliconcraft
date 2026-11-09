//! Routability-driven placement: the inflation rule, the rationing, the density model under
//! inflation and the rounds of `global_routable`.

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
use sc_grid::TileGrid;
use sc_kernel::{Env, run_at};
use sc_place::gp::filler;
use sc_place::gp::routability::{congestion, next_ratios, utilisation};
use sc_place::knobs::{GlobalKnobs, RoutabilityKnobs};
use sc_place::rudy::{DEMAND_FRAC_BITS, rudy};
use sc_place::{Density, GpState, Init, PlaceModel, RouteMap, global, global_routable};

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
    RouteMap::new(grid, vec![per_tile; n], FRAC).unwrap()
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
    let (r, _) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, 1e18);
    let want = (1.2_f64 / 0.95).powf(2.0);
    assert!((r[first] - want).abs() < 1e-12, "{} {want}", r[first]);
    // Below the floor: no change. Fixed objects never change.
    util[t] = 0.9;
    let (r, s) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, 1e18);
    assert!(r.iter().all(|&v| v == 1.0));
    assert_eq!(s.added, 0.0);
    // 1.9 / 0.95 squared is 4: capped at max_ratio 3.
    util[t] = 1.9;
    let (r, s) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, 1e18);
    assert_eq!(r[first], 3.0);
    assert_eq!(s.max, 3.0);
    let fixed = (0..m.objs.len()).find(|&i| !m.objs.movable[i]).unwrap();
    assert_eq!(r[fixed], 1.0);
}

#[test]
fn ratios_accumulate_over_rounds_up_to_the_cap() {
    let m = synth(200);
    let map = flat(grid_of(&m, 16), 1000);
    let (x, y) = cells_at_origin(&m);
    let (first, t) = tile_of_first_cell(&m, &map, &x, &y);
    let mut util = vec![0.0; map.grid().len()];
    util[t] = 1.2;
    let k = knobs();
    let mut prev = vec![1.0; m.objs.len()];
    prev[first] = 1.5;
    let (r, _) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, 1e18);
    let dr = (1.2_f64 / 0.95).powf(2.0);
    assert!((r[first] - 1.5 * dr).abs() < 1e-12, "{}", r[first]);
    // A cell out of the hot tiles keeps its earlier ratio.
    let other = (0..m.objs.len())
        .find(|&i| m.objs.movable[i] && i != first)
        .unwrap();
    let mut prev = vec![1.0; m.objs.len()];
    prev[other] = 1.7;
    let none = vec![0.0; map.grid().len()];
    let (r, _) = next_ratios(&m, (&x, &y), &none, &map, &prev, &k, 1e18);
    assert_eq!(r[other], 1.7);
    // Accumulation stops at max_ratio.
    prev[first] = 2.9;
    let (r, _) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, 1e18);
    assert_eq!(r[first], 3.0);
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
    let (full, s) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, 1e18);
    assert_eq!(s.scale, 1.0);
    let total = s.added;
    assert!(total > 0.0);
    let (half, s2) = next_ratios(&m, (&x, &y), &util, &map, &prev, &k, total / 2.0);
    assert!((s2.scale - 0.5).abs() < 1e-12, "{}", s2.scale);
    assert!((s2.added - total / 2.0).abs() < total * 1e-9);
    // The excess of every ratio is halved, not the ratios.
    for i in 0..full.len() {
        assert!((half[i] - 1.0 - (full[i] - 1.0) / 2.0).abs() < 1e-12);
    }
    assert_eq!(s2.max, 2.0);
}

#[test]
fn rc_is_the_mean_of_the_top_half_percent_and_one_percent() {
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
    let map = RouteMap::new(g, cap, FRAC).unwrap();
    let mut util = vec![0.5; map.grid().len()];
    util[7] = 3.0;
    util[8] = 2.0;
    // A tile with no free track never counts, whatever its value.
    util[0] = 100.0;
    let _ = &m;
    // 199 ranked tiles: 0.5 percent is 1 tile (3.0), 1 percent is 2 tiles (mean 2.5).
    assert_eq!(congestion(&util, &map), f64::midpoint(3.0, 2.5));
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
    let u1 = utilisation(&m, &x, &y, &map, 1.0).unwrap();
    let u2 = utilisation(&m, &x, &y, &map, 1.6).unwrap();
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
fn inflation_keeps_the_total_charge_and_the_centre() {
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
    // The fillers gave up exactly the added area.
    assert!((fill(&d) - (before - added)).abs() < 1e-6 * before);
    // A second call replaces the first: the ratios are relative to the true sizes.
    let again = d.inflate(&m, &ratio);
    assert_eq!(again, added);
    d.inflate(&m, &vec![1.0; n]);
    assert_eq!(d.size(first), (w0, h0));
    assert!((fill(&d) - before).abs() < 1e-6 * before);
}

#[test]
fn the_room_is_the_least_of_budget_density_and_fillers() {
    let m = synth(500);
    let gk = GlobalKnobs {
        target_density: 0.7,
        ..GlobalKnobs::default()
    };
    let plan = filler::plan(&m, &gk).unwrap();
    let d = Density::new(&m, &plan, &gk).unwrap();
    let ws = plan.whitespace;
    let fill = plan.w * plan.h * plan.count as f64;
    // 0.1 of the whitespace, when the fillers and the density cap leave that much.
    assert_eq!(d.room(0.01, 0.99), 0.01 * ws);
    // The fillers hold 0.7 ws less the cells: that bounds a large budget.
    assert!((d.room(1.0, 1.0) - fill).abs() < 1e-6 * fill);
    // The density cap: the cap times ws less the movable area.
    let cap = plan.movable_area / ws + 0.001;
    assert_eq!(d.room(1.0, cap), (cap * ws - plan.movable_area).max(0.0));
    // Nothing when the movable area is already over the cap.
    assert_eq!(d.room(1.0, 0.1), 0.0);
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
        let r = global_routable(m, Init::Center, k, None, map, &mut env).unwrap();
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

fn rounds_of(diags: &[Diagnostic]) -> usize {
    let d = diags
        .iter()
        .find(|d| d.code().as_str() == "PLC0412")
        .unwrap();
    d.message.split(' ').next().unwrap().parse().unwrap()
}

#[test]
fn rounds_inflate_notes_and_end_with_the_summary() {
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
    assert!(rounds_of(&diags) >= 1, "{diags:?}");
    // The run is longer than one without rounds: each round runs on from an overflow the inflation raised.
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
fn rounds_do_not_depend_on_the_thread_count() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 0.8);
    let k = rounds_knobs();
    let one = run_rounds(&m, &map, &k, 1);
    assert!(rounds_of(&one.2) >= 1);
    assert!(one.0 == run_rounds(&m, &map, &k, 8).0, "8 threads");
    assert!(one.0 == run_rounds(&m, &map, &k, 16).0, "16 threads");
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
    let b = global_routable(&m, Init::Center, &k, None, &map, &mut e2).unwrap();
    assert!(bits(&a) == bits(&b));
    assert_eq!(a.iters, b.iters);
    let (d, _) = e2.events.take_sorted();
    assert!(d.iter().all(|(_, _, d)| d.code().as_str() != "PLC0411"));
}

#[test]
fn a_run_that_needs_no_rounds_is_the_plain_run_bit_for_bit() {
    // The run pauses at the check overflow, finds RC at the target and resumes from the same
    // iteration: positions, iteration count and every metric equal the plain run's.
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
    assert_eq!(rounds_of(&diags), 0);
    assert_eq!(iters, plain.1);
    assert!(bits == plain.0);
}

#[test]
fn the_budget_bounds_the_area_the_rounds_add() {
    let m = synth(3000);
    let map = calibrated(&m, 12, 1.6);
    let mut k = rounds_knobs();
    k.routability.budget = 0.02;
    let (_, _, diags) = run_rounds(&m, &map, &k, 2);
    let d = diags
        .iter()
        .find(|d| d.code().as_str() == "PLC0412")
        .unwrap();
    let pct: f64 = d
        .message
        .split("added area ")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(pct <= 2.0 + 1e-9, "{}", d.message);
    assert!(pct > 0.5, "{}", d.message);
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
    ] {
        let mut k = rounds_knobs();
        f(&mut k.routability);
        let mut env = Env::default();
        let e = global_routable(&m, Init::Center, &k, None, &map, &mut env).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0409", "{name}");
        assert!(e.message.starts_with(name), "{}", e.message);
    }
}

#[test]
fn a_macro_design_or_a_weigher_is_plc0410() {
    let m = model(&design(&common::synthetic_mixed(200, 2, 5))).0;
    let map = flat(grid_of(&m, 16), 1000);
    let mut env = Env::default();
    let e = global_routable(&m, Init::Center, &rounds_knobs(), None, &map, &mut env).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0410");
    assert!(e.message.contains("movable macro"), "{}", e.message);
}
