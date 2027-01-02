//! The capacity reserve: free tracks that pins and local wiring will use are taken out of the
//! capacity the router plans with.
//!
//! The soft capacity of `SPRoute` 2.0 [He et al., ASP-DAC 2022]: `soft = ratio(cong) * hard`,
//! with `cong = pin density + w * RUDY` of the tile and a logistic ratio that falls from a
//! largest to a least share as the congestion rises,
//! `ratio = min + (max - min) / (1 + exp((cong - mid) * k))`. The hard capacity is the free
//! tracks of the capacity map. RUDY is Spindler and Johannes's rectangular uniform wire density.
//!
//! Units: the pin density of a tile is its pins over its routing sites (the product of the
//! tracks of the lowest horizontal and the lowest vertical layer in it); the RUDY term is the
//! wire the nets spread over the tile over the free track length of all layers in it. Both are
//! pure numbers, so one setting fits every kit.
//!
//! Work: one parallel pass over chunks of nets adds integer fixed-point wire with atomic adds
//! (the sum does not depend on order); a net costs the tiles of its box, as RUDY does. Memory:
//! about 32 bytes per tile on the shaped path at the peak (12 for the pin and wire counts, 8
//! for the congestion, 4 for the ratios, the rest while the counts are copied out of the
//! atomics), none on the uniform path
//! (`min == max`, [`reserve_uniform`]).

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::TileGrid;
use crate::capacity::{CapacityMap, RATIO_ONE, TRACK_FRAC_BITS};
use crate::congestion::PlacedView;
use craft_api::diag::Diagnostic;
use craft_core::id::PinId;
use craft_kernel::{for_chunks_mut, try_map};

/// The nets per task of the pass over the nets. A data partition, not derived from the thread count.
const NET_GRAIN: usize = 1024;

/// Fractional bits of [`LocalUse::wire`].
pub const WIRE_FRAC_BITS: u32 = 8;

/// The static demand of one pin access, in tracks with [`TRACK_FRAC_BITS`] fractional bits: half
/// a track. A pin connected inside its tile and its partner share one track; a pin connected
/// outside takes half with its virtual boundary pin (TritonRoute-WXL, Sec. IV-A2).
pub const PIN_ACCESS_UNIT: u32 = 1 << (TRACK_FRAC_BITS - 1);

/// Pins and wire per tile, in tile order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalUse {
    /// The pins of all nets in the tile (a pin on a tile edge belongs to the upper tile).
    pub pins: Vec<u32>,
    /// The wire of all nets spread over their boxes, in DBU with [`WIRE_FRAC_BITS`]
    /// fractional bits.
    pub wire: Vec<u64>,
}

/// The soft-capacity ratio and the layers it applies to.
#[derive(Clone, Debug, PartialEq)]
pub struct Reserve {
    /// The share of the free tracks left where nothing is used locally.
    pub max: f64,
    /// The share left under the heaviest local use.
    pub min: f64,
    /// The congestion at which the share is halfway between `max` and `min`.
    pub mid: f64,
    /// The slope of the logistic ratio, per unit of congestion.
    pub slope: f64,
    /// The weight of the wire term of the congestion.
    pub rudy_weight: f64,
    /// Per routing layer, lowest first: whether the reserve applies.
    pub layers: Vec<bool>,
}

impl Reserve {
    /// The share of the free tracks left at congestion `cong`, in units of
    /// `1 / RATIO_ONE`, rounded to nearest.
    #[must_use]
    pub fn ratio(&self, cong: f64) -> u32 {
        let r =
            self.min + (self.max - self.min) / (1.0 + libm::exp((cong - self.mid) * self.slope));
        let v = (r.clamp(0.0, 1.0) * f64::from(RATIO_ONE)).round_ties_even();
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to 0..=RATIO_ONE"
        )]
        let v = v as u32;
        v
    }
}

/// The pins and the wire of `view` per tile of `grid`.
///
/// # Errors
/// None today; the signature leaves room for a spent budget.
#[allow(
    clippy::many_single_char_names,
    reason = "box corners and tile indices"
)]
pub fn local_use(grid: &TileGrid, view: &dyn PlacedView) -> Result<LocalUse, Diagnostic> {
    let pins = pin_counts(grid, view, None)?;
    let wire: Vec<AtomicU64> = (0..grid.len()).map(|_| AtomicU64::new(0)).collect();
    let [ax, ay] = grid.axis();
    let nets = view.net_count();
    let ids: Vec<usize> = (0..nets.div_ceil(NET_GRAIN)).collect();
    try_map(&ids, |_, &c| {
        let mut p = Vec::new();
        for net in c * NET_GRAIN..((c + 1) * NET_GRAIN).min(nets) {
            view.pins(net, &mut p);
            if p.len() < 2 {
                continue;
            }
            let (mut x0, mut y0, mut x1, mut y1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
            for q in &p {
                let (x, y) = (i64::from(q.x), i64::from(q.y));
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            }
            let (w, h) = (x1 - x0, y1 - y0);
            let hpwl = w + h;
            if hpwl == 0 {
                continue;
            }
            let (ci0, ci1) = (ax.at(x0), ax.at(x1));
            let (cj0, cj1) = (ay.at(y0), ay.at(y1));
            for j in cj0..=cj1 {
                let oy = overlap(ay.start(j), ay.start(j) + ay.len(j), y0, y1);
                for i in ci0..=ci1 {
                    let ox = overlap(ax.start(i), ax.start(i) + ax.len(i), x0, x1);
                    // The share of the net's length in the tile; a straight net puts its
                    // length by the overlap along the line.
                    let v = if w == 0 {
                        i128::from(oy)
                    } else if h == 0 {
                        i128::from(ox)
                    } else {
                        i128::from(hpwl) * i128::from(ox) * i128::from(oy)
                            / (i128::from(w) * i128::from(h))
                    };
                    let f = u64::try_from(v << WIRE_FRAC_BITS).unwrap_or(0);
                    wire[grid.index(i, j)].fetch_add(f, Ordering::Relaxed);
                }
            }
        }
        Ok(())
    })?;
    Ok(LocalUse {
        pins,
        wire: wire.into_iter().map(AtomicU64::into_inner).collect(),
    })
}

/// The pins of `view` per tile of `grid` (a pin on a tile edge belongs to the upper tile).
///
/// With `None` every pin of every net counts (the pins of [`local_use`]); with `Some(cell_pin)`
/// only the pins that need access (`PlacedView::access_pins`: the cell pins for which
/// `cell_pin` holds, on nets with two pins or more). One parallel pass over chunks of nets,
/// integer adds, so the counts do not depend on the thread count; memory 4 bytes per tile.
///
/// # Errors
/// None today; the signature leaves room for a spent budget.
pub fn pin_counts(
    grid: &TileGrid,
    view: &dyn PlacedView,
    cell_pin: Option<&(dyn Fn(PinId) -> bool + Sync)>,
) -> Result<Vec<u32>, Diagnostic> {
    let pins: Vec<AtomicU32> = (0..grid.len()).map(|_| AtomicU32::new(0)).collect();
    let [ax, ay] = grid.axis();
    let nets = view.net_count();
    let ids: Vec<usize> = (0..nets.div_ceil(NET_GRAIN)).collect();
    try_map(&ids, |_, &c| {
        let mut p = Vec::new();
        for net in c * NET_GRAIN..((c + 1) * NET_GRAIN).min(nets) {
            match cell_pin {
                Some(f) => view.access_pins(net, f, &mut p),
                None => view.pins(net, &mut p),
            }
            for q in &p {
                let t = grid.index(ax.at(i64::from(q.x)), ay.at(i64::from(q.y)));
                pins[t].fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(())
    })?;
    Ok(pins.into_iter().map(AtomicU32::into_inner).collect())
}

/// The length of `[a, b]` inside `[lo, hi]`.
fn overlap(a: i64, b: i64, lo: i64, hi: i64) -> i64 {
    (b.min(hi) - a.max(lo)).max(0)
}

/// The congestion of every tile: its pins over its routing sites plus `rudy_weight` times its
/// wire over its free track length on all layers. A tile without sites or free length counts
/// the term as one pin or one DBU less, so it stays finite.
#[must_use]
pub fn congestion(cap: &CapacityMap, u: &LocalUse, rudy_weight: f64) -> Vec<f64> {
    let lm = cap.layers();
    let lowest = |h: bool| lm.iter().position(|l| l.horizontal == h);
    let (hl, vl) = (lowest(true), lowest(false));
    let free = cap.lengths();
    let mut out = vec![0.0_f64; u.pins.len()];
    for_chunks_mut(&mut out, craft_kernel::GRAIN, |start, chunk| {
        for (k, v) in chunk.iter_mut().enumerate() {
            let t = start + k;
            #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
            let tile = t as crate::Tile;
            let tr = |l: Option<usize>| l.map_or(0, |l| cap.tracks(l, tile));
            // Tracks in 1/256: sites = th * tv / 256^2.
            let sites =
                f64::from(tr(hl)) * f64::from(tr(vl)) / f64::from(1_u32 << (2 * TRACK_FRAC_BITS));
            let pin_density = f64::from(u.pins[t]) / sites.max(1.0);
            #[allow(clippy::cast_precision_loss, reason = "a ratio of lengths")]
            let wire = u.wire[t] as f64
                / f64::from(1_u32 << WIRE_FRAC_BITS)
                / (free[t] as f64 / f64::from(1_u32 << TRACK_FRAC_BITS)).max(1.0);
            *v = pin_density + rudy_weight * wire;
        }
    });
    out
}

/// Derates the layers of `cap` that `r` names by the one share `r.ratio(0)` (`r.min == r.max`):
/// the same capacity as [`reserve_capacity`] gives, with no per-tile arrays.
///
/// # Panics
/// Panics when `r.layers` does not match `cap`.
pub fn reserve_uniform(cap: &mut CapacityMap, r: &Reserve) {
    assert_eq!(r.layers.len(), cap.layers().len(), "one flag per layer");
    let ratio = r.ratio(0.0);
    for (l, &on) in r.layers.iter().enumerate() {
        if on {
            cap.derate_uniform(l, ratio);
        }
    }
}

/// Derates the layers of `cap` that `r` names by the ratio of the congestion of each tile.
///
/// # Panics
/// Panics when `u` or `r.layers` do not match `cap`.
pub fn reserve_capacity(cap: &mut CapacityMap, u: &LocalUse, r: &Reserve) {
    assert_eq!(r.layers.len(), cap.layers().len(), "one flag per layer");
    let cong = congestion(cap, u, r.rudy_weight);
    let mut ratios = vec![0_u32; cong.len()];
    for_chunks_mut(&mut ratios, craft_kernel::GRAIN, |start, chunk| {
        for (k, v) in chunk.iter_mut().enumerate() {
            *v = r.ratio(cong[start + k]);
        }
    });
    for (l, &on) in r.layers.iter().enumerate() {
        if on {
            cap.derate(l, &ratios);
        }
    }
}
