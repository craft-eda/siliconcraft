//! The masks of the wires the router gives: one mask per line of a layer, so the search keeps
//! its states and only its marks read masks.
//!
//! The mask of a line, by its position across the wires:
//!
//! 1. a track has the mask of the track;
//! 2. else a line through pin metal of one mask, where a route lands on that metal, has that
//!    mask;
//! 3. else it has the mask of the nearest track, the lower one on a tie.
//!
//! A wire takes the mask of its line, a wrong-way wire that of its lower end. A via pad takes
//! the mask of the line of its layer at the origin of the via; on a layer below the routing
//! range, where the router has no wire, it takes the mask of the pin metal under the via first.
//! Every mask is a pure function of the design and the position, so the marks, the check of the
//! repair and the written wiring agree and no thread count changes it.

use craft_core::geom::Point;
use craft_core::mask::{Mask, ViaMask};

/// The masks of one layer that the router reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayerMasks {
    /// The library index.
    lib: u16,
    /// True for horizontal wires.
    horizontal: bool,
    /// The tracks across the wires, ascending, each with its mask.
    tracks: Vec<(i32, Mask)>,
    /// The masks of the lines that are no track, by position across the wires, ascending.
    landing: Vec<(i32, Mask)>,
    /// The masks of the pin metal under vias from a layer below the routing range, by point.
    under: Vec<((i32, i32), Mask)>,
}

/// Sorts by key and keeps the keys whose values agree.
fn agreed<K: Ord + Copy>(mut v: Vec<(K, Mask)>) -> Vec<(K, Mask)> {
    v.sort_unstable();
    v.dedup();
    let mut out: Vec<(K, Mask)> = Vec::with_capacity(v.len());
    let mut i = 0;
    while i < v.len() {
        let j = i + v[i..].iter().take_while(|x| x.0 == v[i].0).count();
        if j == i + 1 {
            out.push(v[i]);
        }
        i = j;
    }
    out
}

fn find<K: Ord + Copy>(v: &[(K, Mask)], k: K) -> Option<Mask> {
    v.binary_search_by_key(&k, |x| x.0).ok().map(|i| v[i].1)
}

impl LayerMasks {
    /// The masks of layer `lib` with the tracks `tracks` across its wires, and the pin metal a
    /// route lands on: `landing` by position across the wires, `under` by point below the
    /// routing range. Positions where the masks of the pin metal differ are left out.
    #[must_use]
    pub fn new(
        lib: u16,
        horizontal: bool,
        mut tracks: Vec<(i32, Mask)>,
        landing: Vec<(i32, Mask)>,
        under: Vec<((i32, i32), Mask)>,
    ) -> LayerMasks {
        tracks.sort_unstable();
        tracks.dedup_by_key(|x| x.0);
        LayerMasks {
            lib,
            horizontal,
            tracks,
            landing: agreed(landing),
            under: agreed(under),
        }
    }

    fn line(&self, across: i32) -> Mask {
        if let Some(m) = find(&self.tracks, across).or_else(|| find(&self.landing, across)) {
            return m;
        }
        let i = self.tracks.partition_point(|x| x.0 < across);
        let near = [i.checked_sub(1), Some(i)]
            .into_iter()
            .flatten()
            .filter_map(|k| self.tracks.get(k))
            .min_by_key(|x| (i64::from(x.0) - i64::from(across)).abs());
        near.and_then(|x| x.1)
    }

    fn across(&self, p: Point) -> i32 {
        if self.horizontal { p.y } else { p.x }
    }
}

/// The masks of the layers the router reads; every other layer gets no mask.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WireMasks {
    /// Ascending by library index.
    layers: Vec<LayerMasks>,
}

impl WireMasks {
    /// The masks of `layers`.
    #[must_use]
    pub fn new(mut layers: Vec<LayerMasks>) -> WireMasks {
        layers.sort_unstable_by_key(|l| l.lib);
        WireMasks { layers }
    }

    fn layer(&self, lib: u16) -> Option<&LayerMasks> {
        self.layers
            .binary_search_by_key(&lib, |l| l.lib)
            .ok()
            .map(|i| &self.layers[i])
    }

    /// True when wires on library layer `lib` have masks.
    #[must_use]
    pub fn reads(&self, lib: u16) -> bool {
        self.layer(lib).is_some()
    }

    /// The mask of the line of layer `lib` at `across` across its wires.
    #[must_use]
    pub fn line(&self, lib: u16, across: i32) -> Mask {
        self.layer(lib)?.line(across)
    }

    /// The mask of a wire from `a` to `b` on layer `lib`.
    #[must_use]
    pub fn wire(&self, lib: u16, a: Point, b: Point) -> Mask {
        let l = self.layer(lib)?;
        l.line(l.across(a).min(l.across(b)))
    }

    /// The mask of the pad on layer `lib` of a via at `at`.
    #[must_use]
    pub fn pad(&self, lib: u16, at: Point) -> Mask {
        let l = self.layer(lib)?;
        find(&l.under, (at.x, at.y)).unwrap_or_else(|| l.line(l.across(at)))
    }

    /// The masks of a via at `at` between the layers `bottom` and `top`. Its cuts get no mask.
    #[must_use]
    pub fn via(&self, bottom: u16, top: u16, at: Point) -> ViaMask {
        let digit = |m: Mask| m.map_or(0, |m| u32::from(m.get().min(15)));
        let bits = digit(self.pad(top, at)) << 8 | digit(self.pad(bottom, at));
        ViaMask::from_bits(bits).unwrap_or(ViaMask::NONE)
    }
}

/// No layer has masks.
pub static NO_MASKS: WireMasks = WireMasks { layers: Vec::new() };

#[cfg(test)]
mod tests;
