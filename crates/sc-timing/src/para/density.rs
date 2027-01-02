//! The wire density that raises the capacitance per um of a placed signal net.
//!
//! A routed wire couples to its neighbours on the same layer, so its capacitance per um is
//! higher where more tracks are used. The estimate reads the density from a RUDY map
//! [`sc_grid::rudy`] of the placed pins of the signal nets, made when a timer with the Steiner
//! wire model is built (the snapshot): the half perimeter of each net spread over the box of
//! its pins, on a tile grid of `wire.signal_density_tile_um`. The density of a net, `rho` in um
//! of wire per square um, is the mean of the map over the box of its pins; the capacitance per
//! um of its detoured length is `c + slope * rho` ([`super::signal_unit`]).
//!
//! The slope, the tile and the placement belong together. The map spreads the half perimeter of
//! a net over its pin box, so for a net smaller than a tile `rho` scales with the tile. A slope
//! is only meaningful with the tile it was fitted at, on a placement made like the one the map
//! is made from; neither has a default.
//!
//! The map follows a bulk change of the placement and is frozen across smaller edits. Whenever
//! the timer builds every net again it builds them on a map of the placement at hand:
//! `Timer::locations_changed`, a commit that changes the placement as a whole, a sync that asks
//! for at least half of the nets again (the commit of a placement command, which writes one
//! place per cell; the sync then asks for every net, at most twice its work), a sync that asks
//! for every net because it cannot tell which moved, and every build again of the timer. The
//! timer is then the one a build at the new places gives. In a smaller update an edited, moved
//! or hypothetical net (a move, a buffer, a stage of a repair) reads the map the timer has over
//! its own box: the density of a region changes little by a few edits, and a map that followed
//! every edit would make the capacitance of every net in a tile depend on every edit, which the
//! incremental timer cannot bound. The fresh build of a self-check is the one build that takes
//! the map of the timer it is compared with, so a patched timer and its check have the same
//! wires.
//!
//! Readers of a placed wire that have no term: the planning rates (`wire_rc_per_dbu_at`, the
//! rate of a wire that is no net yet), and the buffered-net model, which characterises on a
//! wire context with no density, so a net timed through its rows takes the flat rate. Every
//! other reader goes through `unit_at` with the box of the pins of the net.
//!
//! Cost: one parallel pass over the pins of the signal nets for the boxes, the map build of
//! `sc-grid` (O(pins + tiles), integer sums, the same at any thread count), the table of box
//! sums (8 bytes per tile) and a digest of it, a fixed tree over the table. Memory held for the
//! life of the timer: the table, 8 bytes per tile (the map itself is dropped), shared by every
//! build again of the timer. Peak of a build: the boxes, 40 bytes per net, with 8 bytes per net
//! of lengths and two arrays of 8 bytes per tile in the map build, then 24 bytes per tile when
//! the table is made (the map and two arrays); the boxes are dropped after the build. A query
//! is O(1). All parts run in parallel: the boxes per net, the union of the boxes as a tree
//! reduction and the passes of `sc-grid`.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Point, Rect};
use sc_grid::TileGrid;
use sc_grid::rudy::{DensityIndex, NetBox, RudyError, rudy_boxes};

/// The box of net pins `r` as the doubled box of the map.
#[must_use]
pub fn net_box(r: Rect) -> NetBox {
    NetBox {
        lo2: [2 * i64::from(r.lo.x), 2 * i64::from(r.lo.y)],
        hi2: [2 * i64::from(r.hi.x), 2 * i64::from(r.hi.y)],
    }
}

/// The box that holds both, `None` for none.
fn join(a: Option<NetBox>, b: Option<NetBox>) -> Option<NetBox> {
    match (a, b) {
        (Some(a), Some(b)) => Some(NetBox {
            lo2: [a.lo2[0].min(b.lo2[0]), a.lo2[1].min(b.lo2[1])],
            hi2: [a.hi2[0].max(b.hi2[0]), a.hi2[1].max(b.hi2[1])],
        }),
        (a, b) => a.or(b),
    }
}

/// The wire density of a placement, for the wire estimate of the nets of a timer.
#[derive(Clone, Debug, PartialEq)]
pub struct WireDensity {
    index: DensityIndex,
    /// [`DensityIndex::digest`], made at the build: two maps are compared by it.
    digest: u64,
}

impl WireDensity {
    /// The map of the net boxes `boxes` (the box of the placed pins of each signal net, `None`
    /// for a net with fewer than two placed pins) on square tiles of `tile_um`, with
    /// `dbu_per_um` database units per micron. With no net that has a wire the map is empty
    /// (density 0 everywhere), so a timer built on it and a build again agree.
    ///
    /// # Errors
    /// `GRD0002` or `GRD0003` for a tile size the grid refuses (`GRD0003` for more than 2^24
    /// tiles: use a larger `wire.signal_density_tile_um`); an invariant error when the map
    /// cannot be built from boxes inside the grid it was made for.
    pub fn build(
        boxes: &[Option<NetBox>],
        tile_um: f64,
        dbu_per_um: f64,
    ) -> Result<WireDensity, Diagnostic> {
        // The union of the boxes, in doubled units, as a fixed tree over the nets.
        let union = craft_kernel::tree_reduce(
            boxes,
            craft_kernel::GRAIN,
            |c| c.iter().fold(None, |a, b| join(a, *b)),
            join,
        )
        .flatten();
        let coord = |v2: i64| {
            i32::try_from(v2 / 2).map_err(|_| {
                Diagnostic::new(
                    crate::codes::INVARIANT,
                    "the wire density map: a net box beyond 32 bits",
                )
            })
        };
        let area = match union {
            Some(u) => Rect {
                lo: Point {
                    x: coord(u.lo2[0])?,
                    y: coord(u.lo2[1])?,
                },
                hi: Point {
                    x: coord(u.hi2[0])?,
                    y: coord(u.hi2[1])?,
                },
            },
            None => Rect::default(),
        };
        // A die with no width or height still has a tile.
        let area = Rect {
            lo: area.lo,
            hi: Point {
                x: area.hi.x.max(area.lo.x.saturating_add(1)),
                y: area.hi.y.max(area.lo.y.saturating_add(1)),
            },
        };
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a unit count"
        )]
        let dbu = dbu_per_um.round() as u32;
        let grid = TileGrid::square_um(area, tile_um, dbu)?;
        let fail = |e: RudyError| {
            Diagnostic::new(
                crate::codes::INVARIANT,
                format!("the wire density map: {}", e.message(&grid, None)),
            )
        };
        let map = rudy_boxes(&grid, boxes).map_err(fail)?;
        let index = map.density_index(dbu_per_um).map_err(fail)?;
        let digest = index.digest();
        Ok(WireDensity { index, digest })
    }

    /// The wire density over the box `over` (the pins of a net) in um of wire per square um.
    /// A box outside the map is read at its edge.
    #[must_use]
    pub fn rho(&self, over: Rect) -> f64 {
        self.index.mean_um(
            [i64::from(over.lo.x), i64::from(over.lo.y)],
            [i64::from(over.hi.x), i64::from(over.hi.y)],
        )
    }
}

/// The density term of the capacitance of signal wires: the slope and the map it reads.
#[derive(Clone, Debug)]
pub struct DensityTerm {
    /// The rise of the capacitance per um for each um of wire per square um, in fF
    /// (`wire.signal_c_slope_ff`).
    pub slope: f64,
    /// The map, shared by a timer and every build again of it.
    pub map: Arc<WireDensity>,
}

impl PartialEq for DensityTerm {
    /// The same slope and the same map: one allocation, or equal digests (made at the build, so
    /// the cost of a comparison does not grow with the design).
    fn eq(&self, o: &Self) -> bool {
        self.slope.to_bits() == o.slope.to_bits()
            && (Arc::ptr_eq(&self.map, &o.map) || self.map.digest == o.map.digest)
    }
}

impl DensityTerm {
    /// The rise of the capacitance per um of a net whose pins are in `over`, in fF per um.
    #[must_use]
    pub fn extra_c(&self, over: Rect) -> f64 {
        self.slope * self.map.rho(over)
    }
}

/// The box of the points `pts`, `None` for none.
#[must_use]
pub fn box_of(pts: impl IntoIterator<Item = Point>) -> Option<Rect> {
    pts.into_iter()
        .map(|p| Rect { lo: p, hi: p })
        .reduce(|a, b| a.union(&b))
}
