//! RUDY wire demand of a placement model.
//!
//! The method and the arithmetic are in [`sc_grid::rudy`] (RUDY, Spindler and Johannes, DATE
//! 2007, doi 10.1109/DATE.2007.364463). This module reads the pins of a [`PlaceModel`] into the
//! net boxes that it takes (every coordinate doubled, a pin on a half unit is exact), keeps the
//! errors under the codes of this crate (`PLC0904` to `PLC0906`), and gives the placement view
//! the providers read ([`ModelView`]).
//!
//! Memory: the boxes (32 bytes per net, 8 more for the per-net lengths) and two arrays of
//! 8 bytes per tile at a time, independent of the thread count.

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};
use craft_core::id::{InstId, PinId};
use craft_kernel::for_chunks_mut;
use sc_grid::congestion::{PlacedView, Point2};

use crate::codes::{DEMAND_TOO_LARGE, NOT_UNIFORM, PIN_OUTSIDE_TILES};
use crate::model::{ObjSrc, PinOrigin, PlaceModel};
pub use sc_grid::rudy::{DEMAND_FRAC_BITS, DemandStats, NetBox, RudyError, RudyMap, demand_stats};
use sc_grid::tiles::TileGrid;

/// The nets per task. A data partition, not derived from the thread count.
const GRAIN: usize = 2048;

/// The placed nets of a model: each pin at the centre of its shapes. The pins are rounded down
/// to whole database units for a router and exact in doubled units for RUDY.
#[derive(Clone, Copy, Debug)]
pub struct ModelView<'a> {
    m: &'a PlaceModel,
    pos: &'a [Point],
    orient: &'a [Orient],
}

impl<'a> ModelView<'a> {
    /// The nets of `m` with object `i` at `pos[i]` and orientation `orient[i]`.
    ///
    /// # Panics
    /// Panics when `pos` or `orient` has fewer entries than the model has objects.
    #[must_use]
    pub fn new(m: &'a PlaceModel, pos: &'a [Point], orient: &'a [Orient]) -> Self {
        assert!(
            pos.len() >= m.objs.len() && orient.len() >= m.objs.len(),
            "one position and orientation per object"
        );
        ModelView { m, pos, orient }
    }
}

impl PlacedView for ModelView<'_> {
    fn instance_places(&self, out: &mut Vec<(InstId, Point, Orient)>) -> bool {
        out.clear();
        out.extend(
            self.m
                .objs
                .src
                .iter()
                .enumerate()
                .filter_map(|(i, s)| match s {
                    ObjSrc::Inst(inst) => Some((*inst, self.pos[i], self.orient[i])),
                    ObjSrc::Port(_) => None,
                }),
        );
        true
    }

    fn net_count(&self) -> usize {
        self.m.net_count()
    }

    fn pins(&self, net: usize, out: &mut Vec<Point>) {
        out.clear();
        for p in self.m.nets.row(net) {
            let q = pin2(
                self.m,
                self.pos,
                self.orient,
                p.obj as usize,
                p.slot as usize,
            );
            let at = |v2: i64| i32::try_from(v2.div_euclid(2)).unwrap_or(i32::MAX);
            out.push(Point {
                x: at(q[0]),
                y: at(q[1]),
            });
        }
    }

    fn access_pins(&self, net: usize, cell_pin: &dyn Fn(PinId) -> bool, out: &mut Vec<Point>) {
        out.clear();
        // A net with one placed pin (or none) has nothing to connect; a port is not a cell.
        if self.m.nets.row(net).len() < 2 {
            return;
        }
        for p in self.m.nets.row(net) {
            let PinOrigin::Inst(pin) = self.m.pin_origin[p.slot as usize] else {
                continue;
            };
            if !cell_pin(pin) {
                continue;
            }
            let q = pin2(
                self.m,
                self.pos,
                self.orient,
                p.obj as usize,
                p.slot as usize,
            );
            let at = |v2: i64| i32::try_from(v2.div_euclid(2)).unwrap_or(i32::MAX);
            out.push(Point {
                x: at(q[0]),
                y: at(q[1]),
            });
        }
    }

    fn pins_doubled(&self, net: usize, out: &mut Vec<Point2>) {
        out.clear();
        for p in self.m.nets.row(net) {
            out.push(pin2(
                self.m,
                self.pos,
                self.orient,
                p.obj as usize,
                p.slot as usize,
            ));
        }
    }
}

/// The boxes of the nets of `m` at `pos` with `orient`, in net order; `None` for a net with
/// fewer than two pins.
///
/// # Panics
/// Panics when `pos` or `orient` has fewer entries than the model has objects.
#[must_use]
pub fn net_boxes(m: &PlaceModel, pos: &[Point], orient: &[Orient]) -> Vec<Option<NetBox>> {
    assert!(
        pos.len() >= m.objs.len() && orient.len() >= m.objs.len(),
        "one position and orientation per object"
    );
    let mut out = vec![None; m.net_count()];
    for_chunks_mut(&mut out, GRAIN, |start, chunk| {
        for (k, b) in chunk.iter_mut().enumerate() {
            let pins = m.nets.row(start + k);
            if pins.len() < 2 {
                continue;
            }
            let (mut lo, mut hi) = ([i64::MAX; 2], [i64::MIN; 2]);
            for p in pins {
                let q = pin2(m, pos, orient, p.obj as usize, p.slot as usize);
                for a in 0..2 {
                    lo[a] = lo[a].min(q[a]);
                    hi[a] = hi[a].max(q[a]);
                }
            }
            *b = Some(NetBox { lo2: lo, hi2: hi });
        }
    });
    out
}

fn pin2(m: &PlaceModel, pos: &[Point], orient: &[Orient], obj: usize, slot: usize) -> [i64; 2] {
    let off = m.pin_off2(obj, slot, orient[obj]);
    [
        2 * i64::from(pos[obj].x) + off[0],
        2 * i64::from(pos[obj].y) + off[1],
    ]
}

/// The cells and the pins per tile: for every tile of `grid` the area (DBU squared) of the
/// objects with their centre in it, leaving out those with `skip[object]`, and the pins of the
/// nets at their positions. Ports have no area; a pin outside the grid counts in the nearest
/// tile.
///
/// Integer additions into atomic counters, in tasks of `GRAIN` objects or nets, so the
/// result does not depend on the thread count or the order of the tasks. Memory: 8 bytes per
/// tile and 4 per tile.
///
/// # Errors
/// The error of the parallel map.
///
/// # Panics
/// Panics when `pos`, `orient` or `skip` has fewer entries than the model has objects.
pub fn tile_counts(
    m: &PlaceModel,
    pos: &[Point],
    orient: &[Orient],
    skip: &[bool],
    grid: &TileGrid,
) -> Result<(Vec<u64>, Vec<u32>), Diagnostic> {
    tile_counts_grained(m, pos, orient, skip, grid, GRAIN)
}

/// [`tile_counts`] with the tasks of `grain` objects or nets (the result is the same for any
/// grain; a test says so).
///
/// # Errors
/// The error of the parallel map.
///
/// # Panics
/// As [`tile_counts`]; also when `grain` is 0.
pub fn tile_counts_grained(
    m: &PlaceModel,
    pos: &[Point],
    orient: &[Orient],
    skip: &[bool],
    grid: &TileGrid,
    grain: usize,
) -> Result<(Vec<u64>, Vec<u32>), Diagnostic> {
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
    assert!(
        pos.len() >= m.objs.len() && orient.len() >= m.objs.len() && skip.len() >= m.objs.len(),
        "one position, orientation and skip flag per object"
    );
    let [ax, ay] = grid.axis();
    let area: Vec<AtomicU64> = (0..grid.len()).map(|_| AtomicU64::new(0)).collect();
    let pins: Vec<AtomicU32> = (0..grid.len()).map(|_| AtomicU32::new(0)).collect();
    let objs: Vec<usize> = (0..m.objs.len()).step_by(grain).collect();
    craft_kernel::try_map(&objs, |_, &start| {
        for i in start..(start + grain).min(m.objs.len()) {
            if skip[i] || !matches!(m.objs.src[i], crate::model::ObjSrc::Inst(_)) {
                continue;
            }
            let (w, h) = m.objs.size(i, orient[i]);
            let cx = i64::from(pos[i].x) + i64::from(w) / 2;
            let cy = i64::from(pos[i].y) + i64::from(h) / 2;
            let a = u64::try_from(i64::from(w) * i64::from(h)).unwrap_or(0);
            area[grid.index(ax.at(cx), ay.at(cy))].fetch_add(a, Relaxed);
        }
        Ok(())
    })?;
    let nets: Vec<usize> = (0..m.net_count()).step_by(grain).collect();
    craft_kernel::try_map(&nets, |_, &start| {
        for n in start..(start + grain).min(m.net_count()) {
            for p in m.nets.row(n) {
                let o = p.obj as usize;
                let off = m.pin_off2(o, p.slot as usize, orient[o]);
                let x = i64::midpoint(2 * i64::from(pos[o].x), off[0]);
                let y = i64::midpoint(2 * i64::from(pos[o].y), off[1]);
                pins[grid.index(ax.at(x), ay.at(y))].fetch_add(1, Relaxed);
            }
        }
        Ok(())
    })?;
    Ok((
        area.iter().map(|a| a.load(Relaxed)).collect(),
        pins.iter().map(|p| p.load(Relaxed)).collect(),
    ))
}

fn diag(e: &RudyError, grid: &TileGrid, first: Option<String>) -> Diagnostic {
    let code = match e {
        RudyError::Outside { .. } => PIN_OUTSIDE_TILES,
        RudyError::TooLarge { .. } => DEMAND_TOO_LARGE,
        RudyError::NotUniform { .. } => NOT_UNIFORM,
    };
    Diagnostic::new(code, e.message(grid, first))
}

/// The RUDY map of the nets of `m` at `pos` with `orient`.
///
/// # Errors
/// `PLC0904` when a pin lies outside the grid, naming the first such net's pin;
/// `PLC0905` when the total wire is beyond the fixed-point range; `PLC0906` on a grid that is
/// not uniform.
///
/// # Panics
/// Panics when `pos` or `orient` has fewer entries than the model has objects.
pub fn rudy(
    m: &PlaceModel,
    pos: &[Point],
    orient: &[Orient],
    grid: &TileGrid,
) -> Result<RudyMap, Diagnostic> {
    let boxes = net_boxes(m, pos, orient);
    sc_grid::rudy::rudy_boxes(grid, &boxes).map_err(|e| {
        let first = match e {
            RudyError::Outside { first, .. } => {
                let (lo, hi) = sc_grid::rudy::bounds2(grid);
                let pin = m.nets.row(first).iter().find_map(|p| {
                    let q = pin2(m, pos, orient, p.obj as usize, p.slot as usize);
                    let out = (0..2).any(|a| q[a] < lo[a] || q[a] > hi[a]);
                    out.then_some((p.obj as usize, q))
                });
                Some(pin.map_or_else(String::new, |(obj, q)| {
                    format!(
                        "; first: a pin of {} at ({}, {})",
                        m.objs.name[obj],
                        half(q[0]),
                        half(q[1])
                    )
                }))
            }
            _ => None,
        };
        diag(&e, grid, first)
    })
}

/// The RUDY map of the net boxes `boxes` (doubled coordinates); `None` is a net with no wire.
///
/// # Errors
/// `PLC0904` when a box leaves the grid, naming the first such net by index;
/// `PLC0905` when the total wire is beyond the fixed-point range; `PLC0906` on a grid that is
/// not uniform.
pub fn rudy_boxes(grid: &TileGrid, boxes: &[Option<NetBox>]) -> Result<RudyMap, Diagnostic> {
    sc_grid::rudy::rudy_boxes(grid, boxes).map_err(|e| diag(&e, grid, None))
}

/// A doubled coordinate in DBU.
#[allow(clippy::cast_precision_loss, reason = "a coordinate for a message")]
fn half(v2: i64) -> f64 {
    v2 as f64 / 2.0
}
