//! The wire rate field: the expected capacitance per um of a wire on each routing layer in each
//! tile, from how full the tracks of the tiles are.
//!
//! [`RateField::build`] applies a model ([`WireRates`]: [`craft_rcx_rules::Expect`] for the extraction
//! tables, or the model of a library) to the occupancy of every tile: the signal tracks and the supply and blocked tracks of each layer. A wire in a tile
//! then costs its length times the rate of its layer there; the field is the one place that
//! knows the model, so a net sum over a global route and the estimate of the timer read the
//! same numbers.
//!
//! The neighbour occupancy of a wire is conditioned on the wire itself: of the `N` tracks of
//! the tile on its layer, `s` are occupied by signal wires (the wire among them when the layer
//! is used at all) and `b` by supply and blockages, so the other tracks are occupied with
//! probability `(b + max(s - 1, 0)) / (N - 1)`. The context takes the fill `s / N` and `b / N`
//! of every layer in the tile.
//!
//! Work: one model evaluation per tile and layer, in parallel over chunks of tiles; the result
//! does not depend on the thread count. Memory: 8 bytes per tile and layer.

use craft_kernel::for_chunks_mut;
use craft_rcx_rules::{Expect, Fill};

use crate::tiles::{Tile, TileGrid};

/// The source of the expected capacitance: what a wire of a metal (from 1) has in expectation from
/// how full the layers around it are.
pub trait WireRates: Sync {
    /// The number of metals.
    fn metal_count(&self) -> usize;

    /// The capacitance per um in fF of a wire of `metal` whose other tracks are occupied with
    /// probability `neighbour`, with the layers filled as `fills` (index `metal - 1`).
    fn rate(&self, metal: usize, neighbour: f64, fills: &[Fill]) -> f64;

    /// What a wire of `metal` has more as the source of each metal above it, `(metal, rate)`, on
    /// wires of at least [`WireRates::source_overlap_um`]. Only the extraction tables have it.
    fn diag_as_source(&self, _metal: usize, _fills: &[Fill]) -> Vec<(usize, f64)> {
        Vec::new()
    }

    /// The length in um from which a wire of `metal` has that term.
    fn source_overlap_um(&self, _metal: usize) -> f64 {
        0.0
    }
}

impl WireRates for Expect {
    fn metal_count(&self) -> usize {
        Expect::metal_count(self)
    }

    fn rate(&self, metal: usize, neighbour: f64, fills: &[Fill]) -> f64 {
        Expect::rate(self, metal, neighbour, fills)
    }

    fn diag_as_source(&self, metal: usize, fills: &[Fill]) -> Vec<(usize, f64)> {
        Expect::diag_as_source(self, metal, fills)
    }

    fn source_overlap_um(&self, metal: usize) -> f64 {
        Expect::source_overlap_um(self, metal)
    }
}

/// The tiles per task of the build.
const TILE_GRAIN: usize = 1 << 10;

/// The capacitance at the vias of a layer of the route in fF, all 0 where the wire data has none. The
/// length of a wire, its half width past an end and one width for each landing are priced by the
/// rate of the layer; this is what comes on top.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViaCap {
    /// The end of a wire at a via.
    pub end: f64,
    /// A landing of a stack that passes the layer.
    pub landing: f64,
    /// What the metals below and above the cut to the next layer have less, with landings on both.
    pub cut: f64,
    /// The same on top for each of the two that is a wire.
    pub cut_wire: f64,
    /// For the lowest layer of the route the stack down to the pin, with its landing there: below a
    /// landing, and below the end of a wire.
    pub down: [f64; 2],
}

/// What the rate of a layer needs besides the fill.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerRate {
    /// The metal number of the layer in the rules, from 1.
    pub metal: usize,
    /// The default width of a wire in um.
    pub width_um: f64,
    /// The resistance of the wire in kOhm per um.
    pub r_kohm_per_um: f64,
    /// The resistance of the via stack from this layer to the next one in kOhm.
    pub via_up_kohm: f64,
    /// The resistance of the via stack from the layer below this one in the library (the pin
    /// layer for the lowest layer of the route) to this one in kOhm.
    pub via_down_kohm: f64,
    /// The capacitance at its vias.
    pub via_c: ViaCap,
}

/// The occupancy of one layer, in tracks per tile.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerOcc {
    /// The tracks used by signal wires.
    pub signal: Vec<f32>,
    /// The tracks taken by supply wiring and blockages.
    pub supply: Vec<f32>,
    /// The tracks of the tile before any blockage.
    pub tracks: Vec<f32>,
}

/// The lengths of the runs of one layer, for the share of its wire length that lies in runs of
/// at least a given length.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LengthLaw {
    /// The run lengths in um, ascending.
    lens: Vec<f64>,
    /// `tail[i]` is the length of the runs `i..` in um; one more entry than `lens`, ending in 0.
    tail: Vec<f64>,
}

impl LengthLaw {
    /// The law of the runs of `lengths` (um, any order).
    #[must_use]
    pub fn new(mut lengths: Vec<f64>) -> Self {
        lengths.sort_by(f64::total_cmp);
        let mut tail = vec![0.0; lengths.len() + 1];
        for i in (0..lengths.len()).rev() {
            tail[i] = tail[i + 1] + lengths[i];
        }
        Self {
            lens: lengths,
            tail,
        }
    }

    /// The share of the wire length that lies in runs of at least `min_um`; 0 for no wire.
    #[must_use]
    pub fn share_at_least(&self, min_um: f64) -> f64 {
        let total = self.tail.first().copied().unwrap_or(0.0);
        if total <= 0.0 {
            return 0.0;
        }
        let i = self.lens.partition_point(|&l| l < min_um);
        self.tail[i] / total
    }
}

/// The expected capacitance per um of every routing layer in every tile.
#[derive(Clone, Debug)]
pub struct RateField {
    grid: TileGrid,
    layers: Vec<LayerRate>,
    c: Vec<Vec<f64>>,
    /// The diagonal fringe per um that a run of at least `source_min_um` has as the source.
    src: Vec<Vec<f64>>,
    source_min_um: Vec<f64>,
}

impl RateField {
    /// The field of `layers` (lowest first) on `grid` from their occupancy.
    #[must_use]
    pub fn build(
        grid: &TileGrid,
        expect: &dyn WireRates,
        layers: &[LayerRate],
        occ: &[LayerOcc],
        laws: &[LengthLaw],
    ) -> Self {
        let tiles = grid.len();
        let mut rate: Vec<Vec<f64>> = vec![vec![0.0; tiles]; layers.len()];
        let mut src: Vec<Vec<f64>> = vec![vec![0.0; tiles]; layers.len()];
        let source_min_um: Vec<f64> = layers
            .iter()
            .map(|l| expect.source_overlap_um(l.metal))
            .collect();
        let metals = expect.metal_count();
        for l in 0..layers.len() {
            let mut out = std::mem::take(&mut rate[l]);
            let mut out_src = std::mem::take(&mut src[l]);
            for_chunks_mut(&mut out_src, TILE_GRAIN, |start, chunk| {
                let mut fills = vec![Fill::default(); metals];
                for (k, v) in chunk.iter_mut().enumerate() {
                    let tile = start + k;
                    for (j, lr) in layers.iter().enumerate() {
                        let o = &occ[j];
                        let n = f64::from(o.tracks[tile]).max(1.0);
                        if let Some(f) = fills.get_mut(lr.metal.wrapping_sub(1)) {
                            *f = Fill {
                                signal: (f64::from(o.signal[tile]) / n).clamp(0.0, 1.0),
                                supply: (f64::from(o.supply[tile]) / n).clamp(0.0, 1.0),
                            };
                        }
                    }
                    // The overlap blocks on layer `k` carry the threshold when the wires of `k`
                    // that they lie under are long enough: the share of its wire length in
                    // runs of at least the overlap the threshold needs.
                    *v = expect
                        .diag_as_source(layers[l].metal, &fills)
                        .iter()
                        .map(|&(k, rate)| {
                            let share = layers
                                .iter()
                                .position(|x| x.metal == k)
                                .and_then(|j| laws.get(j))
                                .map_or(0.0, |law| law.share_at_least(source_min_um[l]));
                            rate * share
                        })
                        .sum();
                }
            });
            src[l] = out_src;
            for_chunks_mut(&mut out, TILE_GRAIN, |start, chunk| {
                let mut fills = vec![Fill::default(); metals];
                for (k, v) in chunk.iter_mut().enumerate() {
                    let tile = start + k;
                    for (j, lr) in layers.iter().enumerate() {
                        let o = &occ[j];
                        let n = f64::from(o.tracks[tile]).max(1.0);
                        if let Some(f) = fills.get_mut(lr.metal.wrapping_sub(1)) {
                            *f = Fill {
                                signal: (f64::from(o.signal[tile]) / n).clamp(0.0, 1.0),
                                supply: (f64::from(o.supply[tile]) / n).clamp(0.0, 1.0),
                            };
                        }
                    }
                    let o = &occ[l];
                    let n = f64::from(o.tracks[tile]);
                    let others =
                        f64::from(o.supply[tile]) + (f64::from(o.signal[tile]) - 1.0).max(0.0);
                    let p = if n > 1.0 { others / (n - 1.0) } else { 1.0 };
                    *v = expect.rate(layers[l].metal, p, &fills);
                }
            });
            rate[l] = out;
        }
        Self {
            grid: grid.clone(),
            layers: layers.to_vec(),
            c: rate,
            src,
            source_min_um,
        }
    }

    /// The first layer with a tile whose rate is no number, as an index of the field: its wire data has no answer.
    #[must_use]
    pub fn without_rate(&self) -> Option<usize> {
        self.c.iter().position(|l| l.iter().any(|c| !c.is_finite()))
    }

    /// The grid of the field.
    #[must_use]
    pub fn grid(&self) -> &TileGrid {
        &self.grid
    }

    /// The layers, lowest first.
    #[must_use]
    pub fn layers(&self) -> &[LayerRate] {
        &self.layers
    }

    /// The diagonal fringe per um in fF that a run of layer `layer` in `tile` has as the source
    /// (only for a run of at least [`RateField::source_min_um`]).
    #[must_use]
    pub fn c_src_per_um(&self, layer: usize, tile: Tile) -> f64 {
        self.src[layer][tile as usize]
    }

    /// The length in um from which a run of `layer` has the diagonal term as a source.
    #[must_use]
    pub fn source_min_um(&self, layer: usize) -> f64 {
        self.source_min_um[layer]
    }

    /// The capacitance per um in fF of layer `layer` in `tile`.
    #[must_use]
    pub fn c_per_um(&self, layer: usize, tile: Tile) -> f64 {
        self.c[layer][tile as usize]
    }

    /// The cost of the straight wire between `a` and `b` (DBU along one axis) on `layer`, at
    /// the coordinate `fixed` across it: its length in each tile it crosses times the rate of
    /// the layer there, the resistance of the layer per um, the diagonal source term for the
    /// length in each tile when `long` (the run it belongs to is at least
    /// [`RateField::source_min_um`]), and half the width of the layer at the low end and at the
    /// high end when `ends` say so (the extraction takes a wire its width longer than its centre
    /// line). The one place that prices a wire, for the net sums of a global route and the
    /// estimate of the timer.
    #[must_use]
    pub fn wire(
        &self,
        layer: usize,
        horizontal: bool,
        fixed: i64,
        (from, to): (i64, i64),
        (long, lo_end, hi_end): (bool, bool, bool),
    ) -> WireRc {
        let [ax, ay] = self.grid.axis();
        let (along, across) = if horizontal { (ax, ay) } else { (ay, ax) };
        let (lo, hi) = (from.min(to), from.max(to));
        let line = across.at(fixed);
        let tile = |i: usize| {
            if horizontal {
                self.grid.index(i, line)
            } else {
                self.grid.index(line, i)
            }
        };
        let mut w = WireRc::default();
        let (i0, i1) = (along.at(lo), along.at(hi));
        let mut source = 0.0;
        for i in i0..=i1 {
            let s0 = along.start(i).max(lo);
            let s1 = (along.start(i) + along.len(i)).min(hi);
            if s1 > s0 {
                #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
                let um = (s1 - s0) as f64 / 1000.0;
                w.add(&self.pad(layer, tile(i), um));
                if long {
                    #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                    let t = tile(i) as u32;
                    source += um * self.c_src_per_um(layer, t);
                }
            }
        }
        let half = self.layers[layer].width_um / 2.0;
        let end = self.layers[layer].via_c.end;
        if lo_end {
            w.add(&self.pad(layer, tile(i0), half));
            w.c_ff += end;
        }
        if hi_end {
            w.add(&self.pad(layer, tile(i1), half));
            w.c_ff += end;
        }
        w.c_ff += source;
        w
    }

    /// The cost of `um` of wire on `layer` in the tile with index `tile`.
    #[must_use]
    pub fn pad(&self, layer: usize, tile: usize, um: f64) -> WireRc {
        #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
        let t = tile as u32;
        WireRc {
            c_ff: um * self.c_per_um(layer, t),
            r_kohm: um * self.layers[layer].r_kohm_per_um,
            len_um: um,
        }
    }

    /// The resistance in kOhm of the via stack between the route layers `a` and `b`.
    #[must_use]
    pub fn stack_kohm(&self, a: usize, b: usize) -> f64 {
        let (lo, hi) = (a.min(b), a.max(b));
        (lo..hi).map(|l| self.layers[l].via_up_kohm).sum()
    }

    /// The capacitance in fF on top of wires and landings of the via stack between the layers `a` and
    /// `b`, whose lower and upper end is a wire or a landing. 0 without a cut.
    #[must_use]
    pub fn stack_ff(&self, a: usize, b: usize, wires: [bool; 2]) -> f64 {
        let (lo, hi) = (a.min(b), a.max(b));
        let mut c = 0.0;
        for l in lo..hi {
            let v = &self.layers[l].via_c;
            let count = u8::from(l == lo && wires[0]) + u8::from(l + 1 == hi && wires[1]);
            c -= v.cut + v.cut_wire * f64::from(count);
            if l > lo {
                c += v.landing;
            }
        }
        c
    }

    /// The same for the stack from a pin to a wire on `layer`, with the landing on the lowest layer
    /// when it passes it.
    #[must_use]
    pub fn pin_stack_ff(&self, layer: usize) -> f64 {
        let v = &self.layers[0].via_c;
        if layer == 0 {
            v.down[1]
        } else {
            v.down[0] + v.landing + self.stack_ff(0, layer, [false, true])
        }
    }

    /// The resistance of the stack from a pin (on the pin layer, below the route) to `layer`.
    #[must_use]
    pub fn pin_stack_kohm(&self, layer: usize) -> f64 {
        self.layers[0].via_down_kohm + self.stack_kohm(0, layer)
    }
}

/// What a straight wire costs: its capacitance, resistance and length.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WireRc {
    /// The capacitance in fF.
    pub c_ff: f64,
    /// The resistance in kOhm.
    pub r_kohm: f64,
    /// The length in um, with the overhang.
    pub len_um: f64,
}

impl WireRc {
    /// Adds `o`.
    pub fn add(&mut self, o: &WireRc) {
        self.c_ff += o.c_ff;
        self.r_kohm += o.r_kohm;
        self.len_um += o.len_um;
    }
}
