//! The route map of a served view (`sc_app::route_map`): after `route.global` the demand and the
//! capacity of the job are the router's own, cell by cell, whatever the knobs of the route; a
//! route that changed under the capacity, a route without the recorded inputs and a design
//! without a route say so; the tiles carry every `GCell` once, and their overflow is the router's.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "test code: small grids, indices and sizes"
)]

use std::sync::Arc;

use craft_api::knob::KnobValue;
use craft_core::geom::{Orient, Point};
use craft_core::id::{InstId, LayerId};
use craft_db::PlaceStatus;
use sc_app::route_map::RouteMapModel;
use sc_grid::TileGrid;
use sc_grid::capacity::{CapacityMap, LayerMap};
use sc_route::groute::{GROUTE, Groute, GrouteLayer};
use serde_json::{Value, json};

use crate::route_global::{params, placed};
use crate::timing_driven::{run, standard};

fn world() -> sc_tiles::World {
    sc_tiles::World {
        origin: [0, 0],
        log2_side: 24,
        zmax: 4,
    }
}

fn built(ctx: &craft_kernel::Ctx) -> Result<RouteMapModel, String> {
    sc_app::route_map::build(&ctx.db.snapshot(), &craft_kernel::Job::default(), &|_| {})
        .map_err(|e| format!("{e:?}"))
}

/// The values of the map file of `route.global`: per cell the free tracks and the demand of each
/// layer, in the order of the file.
fn map_file(text: &str, layers: usize) -> Vec<(Vec<u64>, Vec<u64>)> {
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("column"))
        .map(|l| {
            let f: Vec<u64> = l.split('\t').map(|v| v.parse().unwrap()).collect();
            (
                f[6..6 + layers].to_vec(),
                f[6 + layers..6 + 2 * layers].to_vec(),
            )
        })
        .collect()
}

/// Runs `route.global` with `params` and the knobs `knobs` on the 20-cell design and returns the
/// context and the map file of the router.
fn routed(params: Value, knobs: &[(&str, KnobValue)]) -> (craft_kernel::Ctx, String) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("map.tsv");
    let mut ctx = placed();
    for (k, v) in knobs {
        ctx.env.knobs.insert((*k).to_owned(), v.clone());
    }
    let mut p = params;
    p["map_out"] = json!(file.display().to_string());
    run(&standard(), "route.global", &mut ctx, p).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    (ctx, text)
}

/// The capacity and the demand of the job against the map file, cell by cell and layer by layer.
fn assert_the_router_saw_it(ctx: &craft_kernel::Ctx, text: &str) -> RouteMapModel {
    let m = built(ctx).unwrap();
    let cap = m.cap.as_ref().expect("route.global records its inputs");
    let rows = map_file(text, m.layers.len());
    assert_eq!(rows.len(), m.columns() * m.rows());
    let mut with_demand = 0;
    for (t, (tracks, demand)) in rows.iter().enumerate() {
        for l in 0..m.layers.len() {
            assert_eq!(
                u64::from(cap.layers()[l].tracks[t]),
                tracks[l],
                "tracks {t} {l}"
            );
            assert_eq!(u64::from(m.demand[l][t]), demand[l], "demand {t} {l}");
            with_demand += usize::from(demand[l] > 0);
        }
    }
    assert!(with_demand > 0, "the route has wire");
    m
}

#[test]
fn the_capacity_and_the_demand_of_the_job_are_those_of_the_router_cell_by_cell() {
    let (ctx, text) = routed(params(), &[]);
    let m = assert_the_router_saw_it(&ctx, &text);
    // The tile of the whole world holds every cell once, unblocked: its sums are the map's.
    let t = m.tile(&world(), sc_tiles::TileId { z: 0, x: 0, y: 0 });
    // The cells are far smaller than the tile of the whole world: they are blocks of the level.
    assert!(t.factor > 1, "{}", t.factor);
    assert_eq!(
        t.demand.iter().sum::<u64>(),
        m.demand
            .iter()
            .flatten()
            .map(|v| u64::from(*v))
            .sum::<u64>()
    );
    assert_eq!(
        t.cap.iter().sum::<u64>(),
        (0..m.layers.len())
            .flat_map(|l| (0..m.columns() * m.rows()).map(move |k| (l, k)))
            .map(|(l, k)| m.length(l, k))
            .sum::<u64>()
    );
    let back =
        sc_tiles::heat::decode(&sc_tiles::heat::encode(&t), &sc_tiles::Limits::default()).unwrap();
    assert_eq!(back, t);
}

/// A coarsened grid, a shaped reserve on one layer, another layer range and another cell side: the
/// recorded inputs are all of what the capacity reads, so the job still equals the router.
#[test]
fn the_job_equals_the_router_with_other_knobs_layers_and_cell_side() {
    let (ctx, text) = routed(
        json!({"tile_um": 0.35, "min_layer": "met1", "max_layer": "met3"}),
        &[
            ("route.estimate.coarsen", KnobValue::Int(2)),
            ("route.estimate.reserve_max", KnobValue::Float(0.9)),
            ("route.estimate.reserve_min", KnobValue::Float(0.6)),
            ("route.estimate.reserve_mid", KnobValue::Float(0.3)),
            ("route.estimate.reserve_slope", KnobValue::Float(7.0)),
            ("route.estimate.reserve_rudy_weight", KnobValue::Float(2.5)),
            (
                "route.estimate.reserve_layers",
                KnobValue::List(vec!["met2".to_owned()]),
            ),
        ],
    );
    let m = assert_the_router_saw_it(&ctx, &text);
    assert_eq!(m.layers.len(), 3, "met1 to met3");
    // The reserve changed met2: it holds less than its hard capacity somewhere.
    let (plain, plain_text) = routed(
        json!({"tile_um": 0.35, "min_layer": "met1", "max_layer": "met3"}),
        &[("route.estimate.coarsen", KnobValue::Int(2))],
    );
    let p = assert_the_router_saw_it(&plain, &plain_text);
    assert_ne!(
        m.cap.as_ref().unwrap().layers()[1].tracks,
        p.cap.as_ref().unwrap().layers()[1].tracks,
        "the shaped reserve is in the capacity"
    );
}

#[test]
fn the_job_fails_when_a_recorded_input_differs_from_those_of_the_router() {
    let (mut ctx, _) = routed(params(), &[]);
    let snap = ctx.db.snapshot();
    let mut other = snap.design.ext::<Groute>(&GROUTE).unwrap().clone();
    let inputs = other.grid.capacity.as_mut().unwrap();
    inputs.reserve[0] = 0.5f64.to_bits();
    inputs.reserve[1] = 0.5f64.to_bits();
    let mut t = ctx.db.begin();
    t.set_extension(Arc::new(other)).unwrap();
    let _ = t.commit("test");
    // Another reserve is another capacity on the same grid: it is not the router's.
    assert_stale(&ctx);
}

fn assert_stale(ctx: &craft_kernel::Ctx) {
    match sc_app::route_map::build(&ctx.db.snapshot(), &craft_kernel::Job::default(), &|_| {}) {
        Err(craft_cmd_base::served::BuildError::Failed(d)) => {
            assert_eq!(d.code().as_str(), "APP1466", "{}", d.message);
        }
        other => panic!("{other:?}"),
    }
}

/// A cell moved after the route: the grid is the same, the free tracks of some `GCell` are not
/// (the pins of the cell are static demand), and the job says so instead of drawing it.
#[test]
fn a_cell_moved_after_the_route_is_a_stale_capacity() {
    let (mut ctx, text) = routed(params(), &[]);
    let _ = assert_the_router_saw_it(&ctx, &text);
    let mut t = ctx.db.begin();
    t.place(
        InstId::new(0),
        Point {
            x: 12_000,
            y: 9_000,
        },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    let _ = t.commit("move a cell");
    assert_stale(&ctx);
}

#[test]
fn a_route_with_another_cell_side_is_a_stale_capacity() {
    let (mut ctx, _) = routed(params(), &[]);
    let snap = ctx.db.snapshot();
    let mut g = snap.design.ext::<Groute>(&GROUTE).unwrap().clone();
    g.grid.capacity.as_mut().unwrap().tile_um = 1.4f64.to_bits();
    let mut t = ctx.db.begin();
    t.set_extension(Arc::new(g)).unwrap();
    let _ = t.commit("test");
    assert_stale(&ctx);
}

#[test]
fn a_route_without_inputs_has_a_demand_and_no_capacity_and_no_route_is_unavailable() {
    let mut ctx = placed();
    let e = sc_app::route_map::build(&ctx.db.snapshot(), &craft_kernel::Job::default(), &|_| {})
        .unwrap_err();
    match e {
        craft_cmd_base::served::BuildError::Unavailable(d) => {
            assert_eq!(d.code().as_str(), "APP1465");
        }
        other => panic!("{other:?}"),
    }
    run(&standard(), "route.global", &mut ctx, params()).unwrap();
    let full = built(&ctx).unwrap();
    let snap = ctx.db.snapshot();
    let mut g = snap.design.ext::<Groute>(&GROUTE).unwrap().clone();
    g.grid.capacity = None;
    let mut t = ctx.db.begin();
    t.set_extension(Arc::new(g)).unwrap();
    let _ = t.commit("test");
    let bare = built(&ctx).unwrap();
    assert!(bare.cap.is_none());
    assert_eq!(
        bare.demand, full.demand,
        "the demand does not need the capacity"
    );
    let tile = bare.tile(&world(), sc_tiles::TileId { z: 0, x: 0, y: 0 });
    assert!(!tile.has_cap && tile.cap.is_empty() && tile.over.is_empty());
}

#[test]
fn the_notes_of_the_capacity_reach_the_state_of_the_job() {
    use craft_cmd_base::served::ServedModel as _;
    let (ctx, _) = routed(params(), &[]);
    let m = built(&ctx).unwrap();
    let fields = m.ready_fields();
    let notes = fields["notes"].as_array().unwrap();
    assert!(
        notes
            .iter()
            .any(|n| n["code"] == "RTE0007" && n["message"].as_str().unwrap().contains("li1")),
        "{notes:?}"
    );
}

fn model(
    cells: (usize, usize, i64),
    layers: usize,
    demand: u32,
    tracks: Option<&[u32]>,
) -> RouteMapModel {
    let (nx, ny, w) = cells;
    let xs: Vec<i64> = (0..=nx as i64).map(|i| i * w).collect();
    let ys: Vec<i64> = (0..=ny as i64).map(|i| i * w).collect();
    let cap = tracks.map(|t| {
        let to = |v: &[i64]| -> Vec<i32> { v.iter().map(|x| *x as i32).collect() };
        let grid = TileGrid::from_edges(&to(&xs), &to(&ys)).unwrap();
        let ls = (0..layers)
            .map(|l| LayerMap {
                id: LayerId::new(l as u32),
                horizontal: l % 2 == 0,
                tracks: vec![t[l]; nx * ny],
                track_count: 0,
                total_dbu: 0,
                blocked_dbu: 0,
            })
            .collect();
        CapacityMap::from_layers(grid, ls).unwrap()
    });
    let names = (0..layers)
        .map(|l| GrouteLayer {
            name: format!("met{}", l + 1),
            horizontal: l % 2 == 0,
        })
        .collect();
    RouteMapModel::new(
        (xs, ys),
        names,
        vec![vec![demand; nx * ny]; layers],
        cap,
        Vec::new(),
    )
    .unwrap()
}

/// Layer 0 over by 5 and layer 1 with room: summed overflow is 5, in a cell and in a block of
/// four cells of the pyramid, and never the difference of the sums.
#[test]
fn the_overflow_of_a_tile_is_the_routers_and_survives_the_merge_into_blocks() {
    // 2 by 2 cells of 10 DBU, demand 105 on met1 and 0 on met2. met1 is horizontal with 10 tracks
    // (100 DBU of free length a cell), met2 vertical with 2 tracks (20 DBU).
    let (nx, ny) = (2usize, 2usize);
    let xs: Vec<i64> = vec![0, 10, 20];
    let mut m = model((nx, ny, 10), 2, 0, Some(&[10 << 8, 2 << 8]));
    m.demand[0] = vec![105; nx * ny];
    // Rebuild the pyramid with the edited demand.
    let m = RouteMapModel::new(
        (xs.clone(), xs),
        m.layers.clone(),
        m.demand.clone(),
        m.cap.clone(),
        Vec::new(),
    )
    .unwrap();
    let w = sc_tiles::World {
        origin: [0, 0],
        log2_side: 20,
        zmax: 2,
    };
    let t = m.tile(&w, sc_tiles::TileId { z: 0, x: 0, y: 0 });
    // One block of 2 by 2 cells: the tile side is far above the cell side.
    assert_eq!((t.factor, t.cells.len()), (2, 1));
    // Over by 5 on four cells of met1: 20, whatever the room of met2 (4 * 20 DBU).
    assert_eq!(
        t.value(
            0,
            sc_tiles::heat::HeatMode::Overflow,
            sc_tiles::heat::ALL_LAYERS
        ),
        20
    );
    let (d, c) = t.at(0, sc_tiles::heat::ALL_LAYERS);
    assert_eq!(
        d.saturating_sub(c >> 8),
        0,
        "the sums alone would give no overflow: {d} against {}",
        c >> 8
    );
}

/// The level of a tile is one number for the whole level: with a cell side that does not divide
/// the tile side, a count that straddles the limit of cells of a tile, and at every level, each
/// `GCell` is in exactly one drawn block and nothing is dropped.
#[test]
fn every_gcell_is_drawn_once_at_every_level_and_neighbours_never_mix_block_sizes() {
    for (side, expect_blocked) in [(23i64, false), (22, true)] {
        // 4096 DBU of world: the tile of level 0 holds 180 (side 23) or 188 (side 22) columns and
        // rows of cells at the most, which is either side of the limit of 32 768 cells.
        let n = (4096 / side) as usize;
        let m = model((n, n, side), 1, 1, None);
        let w = sc_tiles::World {
            origin: [0, 0],
            log2_side: 12,
            zmax: 3,
        };
        assert_eq!(m.level_for(&w, 0) > 0, expect_blocked, "side {side}");
        for z in 0..=3u8 {
            let per = 1u32 << z;
            let mut seen = vec![0u32; n * n];
            let mut demand = 0u64;
            let mut factors = std::collections::BTreeSet::new();
            for ty in 0..per {
                for tx in 0..per {
                    let t = m.tile(&w, sc_tiles::TileId { z, x: tx, y: ty });
                    factors.insert(t.factor);
                    for (k, c) in t.cells.iter().enumerate() {
                        let f = t.factor as usize;
                        for row in (c[1] as usize * f)..((c[1] as usize + 1) * f).min(n) {
                            for col in (c[0] as usize * f)..((c[0] as usize + 1) * f).min(n) {
                                seen[row * n + col] += 1;
                            }
                        }
                        demand += t.at(k, sc_tiles::heat::ALL_LAYERS).0;
                    }
                }
            }
            assert_eq!(factors.len(), 1, "side {side} level {z}: {factors:?}");
            assert!(
                seen.iter().all(|c| *c == 1),
                "side {side} level {z}: every cell once, {} missing, {} twice",
                seen.iter().filter(|c| **c == 0).count(),
                seen.iter().filter(|c| **c > 1).count()
            );
            assert_eq!(demand, (n * n) as u64, "side {side} level {z}");
        }
    }
}
