//! The route map of a served view: the demand and the capacity of the routing grid of the stored
//! global route, per `GCell` and layer, as the job `route`. The demand is the one the router
//! ends with (`Groute::demand`, `RouteGrid::walk` over the stored wires). The capacity is made
//! again with the function the router builds its own with (`route::estimate::usable_capacity`,
//! `sc_route::host`) from the design and the inputs `route.global` recorded in `groute.grid`
//! (`GrouteCapacity`): nothing of the capacity is stored but a digest of it, and the job fails
//! (`APP1466`) when the capacity made again is not the one the router planned on (another grid, or
//! another count of free tracks in any `GCell` of any layer: a cell, a macro, a blockage or special
//! wiring changed after the route). A route without those inputs (read from guides) has a demand
//! and no capacity, which the state says (`capacity: false`).
//!
//! The tile layer is `sc_tiles::heat`: the blocks of `2^k` by `2^k` `GCell`s (aligned to the
//! first column and row, so a `GCell` is in exactly one block) whose lower left corner is in the
//! tile, with the demand, the capacity and the overflow of each layer summed over the block. `k` is
//! one for the whole level (`level_for`), from the largest tile of the level, so neighbouring tiles
//! never mix block sizes. The overflow is carried per `GCell` and layer (`max(0, demand -
//! capacity)` on the edge into the `GCell`, the router's own definition) and summed, never taken
//! from sums.
//!
//! Memory: the demand (4 bytes per `GCell` and layer), the capacity map of the router (4 bytes)
//! and a pyramid of the blocks of 2, 4, ... `GCell`s (three `u64` per block and layer, a third of
//! the base in blocks), built once with the job in parallel rows; a tile then reads its own blocks
//! only. The merge of the rows of a level is a copy of the rows in order.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValue, KnobValues, Knobs as _};
use craft_cmd_base::served::{BuildError, ServedModel};
use craft_db::Snapshot;
use craft_kernel::Job;
use sc_grid::SourceFactory as _;
use sc_grid::capacity::{CapacityMap, TRACK_FRAC_BITS};
use sc_place::ModelSource;
use sc_route::groute::{GROUTE, Groute, GrouteCapacity, GrouteLayer, capacity_digest};
use sc_tiles::heat::{HeatTile, MAX_CELLS};
use sc_tiles::{TileId, World};
use serde_json::{Map, Value};

use crate::codes::{SERVED_ROUTE_NONE, SERVED_ROUTE_STALE};

/// The sums of a level of the pyramid: per layer and block, row by row.
struct Level {
    nx: usize,
    ny: usize,
    dem: Vec<Vec<u64>>,
    cap: Vec<Vec<u64>>,
    over: Vec<Vec<u64>>,
}

/// The demand, the capacity and the overflow of one `GCell` or block.
type Sums = (u64, u64, u64);

/// The demand and the capacity of the grid of a stored route.
pub struct RouteMapModel {
    /// The `GCell` boundaries along x in DBU.
    pub xs: Vec<i64>,
    /// The `GCell` boundaries along y.
    pub ys: Vec<i64>,
    /// The routing layers, lowest first.
    pub layers: Vec<GrouteLayer>,
    /// The demand per layer and `GCell` (row by row), DBU of wire on the edge into the `GCell`.
    pub demand: Vec<Vec<u32>>,
    /// The capacity of the edge view the router planned on; none for a route with no recorded
    /// inputs.
    pub cap: Option<CapacityMap>,
    /// The notes the capacity was made with: code and message, in order.
    pub notes: Vec<(String, String)>,
    /// The blocks of 2, 4, ... `GCell`s: `levels[k - 1]` is the level of `2^k`.
    levels: Vec<Level>,
    /// The least width and height of a `GCell` in DBU.
    min_cell: [i64; 2],
}

impl std::fmt::Debug for RouteMapModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RouteMapModel")
            .field("columns", &self.columns())
            .field("rows", &self.rows())
            .field("layers", &self.layers.len())
            .field("capacity", &self.cap.is_some())
            .finish_non_exhaustive()
    }
}

impl RouteMapModel {
    /// The model of `demand` (per layer and `GCell`) and `cap` on the grid `xs` by `ys`: the
    /// pyramid of blocks is made here.
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn new(
        (xs, ys): (Vec<i64>, Vec<i64>),
        layers: Vec<GrouteLayer>,
        demand: Vec<Vec<u32>>,
        cap: Option<CapacityMap>,
        notes: Vec<(String, String)>,
    ) -> Result<RouteMapModel, Diagnostic> {
        let least = |v: &[i64]| v.windows(2).map(|w| w[1] - w[0]).min().unwrap_or(1).max(1);
        let mut m = RouteMapModel {
            min_cell: [least(&xs), least(&ys)],
            xs,
            ys,
            layers,
            demand,
            cap,
            notes,
            levels: Vec::new(),
        };
        m.build_levels()?;
        Ok(m)
    }

    /// The columns of the grid.
    #[must_use]
    pub fn columns(&self) -> usize {
        self.xs.len().saturating_sub(1)
    }

    /// The rows of the grid.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.ys.len().saturating_sub(1)
    }

    /// The free track length of `GCell` `t` on `layer` in DBU times 2^8 (0 without capacity).
    #[must_use]
    pub fn length(&self, layer: usize, t: usize) -> u64 {
        self.cap.as_ref().map_or(0, |c| {
            u64::try_from(c.length(layer, u32::try_from(t).unwrap_or(u32::MAX))).unwrap_or(0)
        })
    }

    /// The demand, the capacity and the overflow of `GCell` `t` on `layer`. The overflow is
    /// `max(0, demand * 2^8 - capacity)`, the router's own, in DBU times 2^8.
    fn base(&self, layer: usize, t: usize) -> Sums {
        let d = u64::from(self.demand[layer][t]);
        let c = self.length(layer, t);
        let o = if self.cap.is_some() {
            (d << TRACK_FRAC_BITS).saturating_sub(c)
        } else {
            0
        };
        (d, c, o)
    }

    /// The sums of block `(i, j)` of `layer` at level `k` (`2^k` `GCell`s a side; 0 is a `GCell`).
    fn block(&self, k: usize, layer: usize, i: usize, j: usize) -> Sums {
        if k == 0 {
            return self.base(layer, j * self.columns() + i);
        }
        let lv = &self.levels[k - 1];
        let t = j * lv.nx + i;
        (
            lv.dem[layer][t],
            lv.cap.get(layer).map_or(0, |v| v[t]),
            lv.over.get(layer).map_or(0, |v| v[t]),
        )
    }

    /// The dimensions of level `k`.
    fn dims(&self, k: usize) -> (usize, usize) {
        if k == 0 {
            (self.columns(), self.rows())
        } else {
            (self.levels[k - 1].nx, self.levels[k - 1].ny)
        }
    }

    #[allow(
        clippy::many_single_char_names,
        reason = "n the layers, k the level, i and j blocks, a and b children, s their sums"
    )]
    fn build_levels(&mut self) -> Result<(), Diagnostic> {
        let n = self.layers.len();
        let has_cap = self.cap.is_some();
        let mut k = 0;
        loop {
            let (nx, ny) = self.dims(k);
            if nx <= 1 && ny <= 1 {
                return Ok(());
            }
            let (nx2, ny2) = (nx.div_ceil(2), ny.div_ceil(2));
            let rows: Vec<usize> = (0..ny2).collect();
            // One task per row of blocks; the rows are joined in order.
            let parts = craft_kernel::try_map(&rows, |_, &j| {
                let mut row: Vec<[Vec<u64>; 3]> = (0..n)
                    .map(|_| [Vec::with_capacity(nx2), Vec::new(), Vec::new()])
                    .collect();
                for i in 0..nx2 {
                    for (l, r) in row.iter_mut().enumerate() {
                        let mut s = (0u64, 0u64, 0u64);
                        for dj in 0..2 {
                            for di in 0..2 {
                                let (a, b) = (2 * i + di, 2 * j + dj);
                                if a < nx && b < ny {
                                    let v = self.block(k, l, a, b);
                                    s = (s.0 + v.0, s.1 + v.1, s.2 + v.2);
                                }
                            }
                        }
                        r[0].push(s.0);
                        if has_cap {
                            r[1].push(s.1);
                            r[2].push(s.2);
                        }
                    }
                }
                Ok(row)
            })?;
            let mut lv = Level {
                nx: nx2,
                ny: ny2,
                dem: vec![Vec::with_capacity(nx2 * ny2); n],
                cap: if has_cap {
                    vec![Vec::with_capacity(nx2 * ny2); n]
                } else {
                    Vec::new()
                },
                over: if has_cap {
                    vec![Vec::with_capacity(nx2 * ny2); n]
                } else {
                    Vec::new()
                },
            };
            for row in parts {
                for (l, [d, c, o]) in row.into_iter().enumerate() {
                    lv.dem[l].extend(d);
                    if has_cap {
                        lv.cap[l].extend(c);
                        lv.over[l].extend(o);
                    }
                }
            }
            self.levels.push(lv);
            k += 1;
        }
    }

    /// The level `k` of the blocks of the tiles of level `z` of `world`: the least `k` for which
    /// the largest tile of the level (a side of `tile_side(z)` DBU holds at most
    /// `ceil(side / least GCell) + 1` columns and rows) holds at most [`MAX_CELLS`] blocks. It is
    /// one number for the whole level, so a block is never cut by a neighbour of another size.
    #[must_use]
    pub fn level_for(&self, world: &World, z: u8) -> usize {
        let side = world.tile_side(z);
        let across = |m: i64| {
            usize::try_from(side.unsigned_abs().div_ceil(m.unsigned_abs()) + 1)
                .unwrap_or(usize::MAX)
        };
        let cx = across(self.min_cell[0]);
        let cy = across(self.min_cell[1]);
        let mut k = 0;
        while k < self.levels.len()
            && cx.div_ceil(1 << k).saturating_mul(cy.div_ceil(1 << k)) > MAX_CELLS
        {
            k += 1;
        }
        k
    }

    /// The tile `id` of the layer: the blocks whose lower left corner is in the tile, each read
    /// from the pyramid.
    #[must_use]
    #[allow(
        clippy::many_single_char_names,
        reason = "b the bounds, t the tile, f the block side, n the layers; c, r, i, j cells"
    )]
    pub fn tile(&self, world: &World, id: TileId) -> HeatTile {
        let b = id.bounds(world);
        let (nx, ny) = (self.columns(), self.rows());
        let edge = |v: &[i64], lo: i64, hi: i64| -> (usize, usize) {
            // The cells whose lower edge is in `[lo, hi)`.
            let n = v.len().saturating_sub(1);
            (
                v[..n].partition_point(|e| *e < lo),
                v[..n].partition_point(|e| *e < hi),
            )
        };
        let (c0, c1) = edge(&self.xs, b[0], b[2]);
        let (r0, r1) = edge(&self.ys, b[1], b[3]);
        let k = self.level_for(world, id.z);
        let f = 1usize << k;
        let mut t = HeatTile {
            id: Some(id),
            layers: u8::try_from(self.layers.len()).unwrap_or(u8::MAX),
            factor: u32::try_from(f).unwrap_or(u32::MAX),
            has_cap: self.cap.is_some(),
            ..HeatTile::default()
        };
        if c0 >= c1 || r0 >= r1 || nx == 0 || ny == 0 {
            return t;
        }
        let (bc0, bc1) = (c0.div_ceil(f), c1.div_ceil(f));
        let (br0, br1) = (r0.div_ceil(f), r1.div_ceil(f));
        let to = |v: i64| i32::try_from(v).unwrap_or(i32::MAX);
        t.first = [
            u32::try_from(bc0).unwrap_or(u32::MAX),
            u32::try_from(br0).unwrap_or(u32::MAX),
        ];
        t.xs = (bc0..=bc1).map(|c| to(self.xs[(c * f).min(nx)])).collect();
        t.ys = (br0..=br1).map(|r| to(self.ys[(r * f).min(ny)])).collect();
        let n = self.layers.len();
        for bc in bc0..bc1 {
            for br in br0..br1 {
                let sums: Vec<Sums> = (0..n).map(|l| self.block(k, l, bc, br)).collect();
                if sums.iter().all(|s| *s == (0, 0, 0)) {
                    continue;
                }
                t.cells.push([
                    u32::try_from(bc).unwrap_or(u32::MAX),
                    u32::try_from(br).unwrap_or(u32::MAX),
                ]);
                t.demand.extend(sums.iter().map(|s| s.0));
                if self.cap.is_some() {
                    t.cap.extend(sums.iter().map(|s| s.1));
                    t.over.extend(sums.iter().map(|s| s.2));
                }
            }
        }
        t
    }
}

impl ServedModel for RouteMapModel {
    fn ready_fields(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("source".to_owned(), "groute".into());
        m.insert("capacity".to_owned(), self.cap.is_some().into());
        m.insert("columns".to_owned(), self.columns().into());
        m.insert("rows".to_owned(), self.rows().into());
        m.insert(
            "layers".to_owned(),
            Value::Array(
                self.layers
                    .iter()
                    .map(|l| {
                        serde_json::json!({
                            "name": l.name,
                            "direction": if l.horizontal { "horizontal" } else { "vertical" },
                        })
                    })
                    .collect(),
            ),
        );
        m.insert(
            "notes".to_owned(),
            Value::Array(
                self.notes
                    .iter()
                    .map(|(code, message)| serde_json::json!({"code": code, "message": message}))
                    .collect(),
            ),
        );
        m
    }

    fn into_any(self: Arc<Self>) -> Arc<dyn std::any::Any + Send + Sync> {
        self
    }

    fn provide(self: Arc<Self>, key: &str, into: &mut craft_kernel::provided::Provided) {
        into.put_keyed(key, self);
    }
}

/// The knob values the capacity of `inputs` is built with: the defaults of `route.estimate` with
/// the recorded values over them.
#[must_use]
pub fn knobs_of(inputs: &GrouteCapacity) -> KnobValues {
    let mut k = KnobValues::new();
    for def in sc_route::RouteEstimateKnobs::defs() {
        k.insert(def.name.clone(), def.default.clone());
    }
    let r = inputs.reserve().clone();
    let mut set = |name: &str, v: KnobValue| k.insert(format!("route.estimate.{name}"), v);
    set("coarsen", KnobValue::Int(inputs.coarsen));
    set("reserve_max", KnobValue::Float(r.max));
    set("reserve_min", KnobValue::Float(r.min));
    set("reserve_mid", KnobValue::Float(r.mid));
    set("reserve_slope", KnobValue::Float(r.slope));
    set("reserve_rudy_weight", KnobValue::Float(r.rudy_weight));
    set("reserve_layers", KnobValue::List(r.layers));
    k
}

/// The capacity of the router's edge view that the route of `g` was planned on, made again, with
/// the notes the build of it made.
///
/// # Errors
/// The errors of the capacity and the placement model, and `APP1466` when the capacity is not
/// the one the router planned on: another grid or other layers, or a digest of the free tracks of
/// every `GCell` and layer that differs from the recorded one.
pub fn capacity_of(
    snap: &Snapshot,
    g: &Groute,
    inputs: &GrouteCapacity,
    job: &Job,
) -> Result<(CapacityMap, Vec<(String, String)>), Diagnostic> {
    let opened = ModelSource::open(snap, job)?;
    let model = opened.extra;
    let mut ctx = craft_kernel::Ctx::new(craft_db::Db::from_snapshot(snap));
    ctx.env.knobs = knobs_of(inputs);
    ctx.env.job = job.clone();
    let cap = super::estimate::usable_capacity(
        &mut ctx.env,
        snap,
        &model,
        (inputs.tile_um(), &inputs.min_layer, &inputs.max_layer),
        true,
    )?;
    let (diags, _) = ctx.env.events.take_sorted();
    let notes = diags
        .iter()
        .map(|d| (d.2.code().as_str().to_owned(), d.2.message.clone()))
        .collect();
    let edges = cap.cap.edges();
    let [ax, ay] = edges.grid().axis();
    let same = ax.edges() == g.grid.xs.as_slice()
        && ay.edges() == g.grid.ys.as_slice()
        && edges.layers().len() == g.grid.layers.len()
        && edges
            .layers()
            .iter()
            .zip(&g.grid.layers)
            .all(|(a, b)| a.horizontal == b.horizontal);
    if !same {
        return Err(Diagnostic::new(
            SERVED_ROUTE_STALE,
            "the capacity of the design is not on the grid of its stored route (other columns, rows or layers): the design changed after `route.global`",
        ));
    }
    if capacity_digest(&edges) != inputs.digest {
        return Err(Diagnostic::new(
            SERVED_ROUTE_STALE,
            "the free tracks of some GCell differ from those the router planned on: a cell, a macro, a blockage or special wiring changed after `route.global`",
        ));
    }
    Ok((edges, notes))
}

/// The tracks of every tile and layer of a route's grid, before any reserve, on the tile grid of
/// the route (not the edge view).
pub struct TrackMaps {
    /// The free tracks: every blocker out, the pins charged.
    pub free: CapacityMap,
    /// The tracks of the open layers.
    pub nominal: CapacityMap,
    /// The free tracks with only the special wiring out: the metal the extraction sees as
    /// neighbours and as context.
    pub supply: CapacityMap,
}

/// The tracks of every tile and layer of the grid of the route of `g` (see [`TrackMaps`]).
///
/// # Errors
/// The errors of the capacity and the placement model, and `APP1466` when the grid or the
/// layers are not those of the stored route.
pub fn physical_tracks_of(
    snap: &Snapshot,
    g: &Groute,
    inputs: &GrouteCapacity,
    job: &Job,
) -> Result<TrackMaps, Diagnostic> {
    let opened = ModelSource::open(snap, job)?;
    let model = opened.extra;
    let mut env = craft_kernel::Env {
        job: job.clone(),
        knobs: knobs_of(inputs),
        ..craft_kernel::Env::default()
    };
    for name in ["reserve_max", "reserve_min"] {
        env.knobs
            .insert(format!("route.estimate.{name}"), KnobValue::Float(1.0));
    }
    let mut notes = Vec::new();
    let base = sc_route::host::usable_base(
        &mut env,
        &snap.design,
        model.dbu_per_um,
        (inputs.tile_um(), &inputs.min_layer, &inputs.max_layer),
        false,
        &mut notes,
    )?;
    let view = super::estimate::model_view(&model);
    let free = sc_route::host::usable_at(&base, &view, &mut notes)?.cap;
    let nominal = base.nominal_map()?;
    let supply = base.wiring_map()?;
    let [ax, ay] = free.grid().axis();
    if ax.edges() != g.grid.xs.as_slice()
        || ay.edges() != g.grid.ys.as_slice()
        || free.layers().len() != g.grid.layers.len()
    {
        return Err(Diagnostic::new(
            SERVED_ROUTE_STALE,
            "the capacity of the design is not on the grid of its stored route",
        ));
    }
    Ok(TrackMaps {
        free,
        nominal,
        supply,
    })
}

/// Makes the route map of `snap`; `step` is told each phase.
///
/// # Errors
/// [`BuildError::Unavailable`] without a global route, [`BuildError::Cancelled`] after
/// `job.cancel()`, else [`BuildError::Failed`] with the diagnostic.
pub fn build(snap: &Snapshot, job: &Job, step: &dyn Fn(&str)) -> Result<RouteMapModel, BuildError> {
    let classify = |d: Diagnostic| {
        if job.is_cancelled() {
            BuildError::Cancelled
        } else {
            BuildError::Failed(d)
        }
    };
    let Some(g) = snap.design.ext::<Groute>(&GROUTE) else {
        return Err(BuildError::Unavailable(Diagnostic::new(
            SERVED_ROUTE_NONE,
            "the checkpoint has no global route, so there is no route map",
        )));
    };
    let (cap, notes) = match &g.grid.capacity {
        Some(inputs) => {
            step("Making the capacity of the routing grid");
            let (c, n) = capacity_of(snap, g, inputs, job).map_err(classify)?;
            (Some(c), n)
        }
        None => (None, Vec::new()),
    };
    step("Counting the demand of the stored route");
    let grid = g.route_grid(cap.clone()).map_err(classify)?;
    let demand = g.demand(&grid).map_err(classify)?;
    let demand: Vec<Vec<u32>> = (0..grid.layers()).map(|l| demand.layer(l)).collect();
    step("Summing the blocks of the levels");
    RouteMapModel::new(
        (g.grid.xs.clone(), g.grid.ys.clone()),
        g.grid.layers.clone(),
        demand,
        cap,
        notes,
    )
    .map_err(classify)
}
