//! The congestion estimator interface: what a placement exposes ([`PlacedView`]), what a provider
//! gives ([`DemandView`]), and the trait that every congestion map comes through
//! ([`CongestionEstimator`]).
//!
//! The trait is our design (`design/routing/congestion-model.md`). A provider turns a placement
//! into a demand per tile (and layer) over a [`ResourceModel`]; a consumer states what it needs
//! ([`Need`]) and is refused, with a code of its own, a provider that cannot give it
//! ([`admits`]). Nothing here caches across calls: a provider keeps the state of its last
//! update and nothing else.
//!
//! The average of the highest shares of a map, ACE, is that of GLARE (Wei et al., DAC 2012,
//! doi 10.1145/2228360.2228499), the measure RC of `RePlAce` (Cheng et al., TCAD 2019,
//! Eq. 14 and 15).

use std::borrow::Cow;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};
use craft_core::id::{InstId, PinId};
use craft_kernel::{GRAIN, Job, for_chunks_mut, tree_reduce};

use crate::rank::{TopShare, rank_desc, top_shares};
use crate::resource::ResourceModel;
use crate::tiles::Tile;

/// A pin position with every coordinate doubled, so a pin on a half unit is exact.
pub type Point2 = [i64; 2];

/// A placement as a router or a map provider sees it: pin positions per net.
///
/// The determinism contract: the pins of a net are the same, in the same order, for the same
/// placement, whatever the thread count or the order of the calls.
pub trait PlacedView: Sync {
    /// The number of nets. Net indices run from 0.
    fn net_count(&self) -> usize;

    /// Writes the pin positions of `net` into `out`, cleared first. Pin 0 is the root of the
    /// tree.
    fn pins(&self, net: usize, out: &mut Vec<Point>);

    /// Writes into `out`, cleared first, the pins of `net` that need access: the pins of cells
    /// for which `cell_pin` holds, on a net with two pins or more. The default is every pin of
    /// such a net, for a view with no database pins behind it; a placement model overrides it.
    fn access_pins(&self, net: usize, cell_pin: &dyn Fn(PinId) -> bool, out: &mut Vec<Point>) {
        let _ = cell_pin;
        self.pins(net, out);
        if out.len() < 2 {
            out.clear();
        }
    }

    /// Writes into `out`, cleared first, where the view has each instance: the instance, its
    /// lower-left corner and its orientation. Returns false, with `out` empty, when the view does
    /// not know (the default); the capacity then takes the obstructions of the cells where the
    /// design has them. A placement model overrides it, so the obstructions follow the cells.
    fn instance_places(&self, out: &mut Vec<(InstId, Point, Orient)>) -> bool {
        out.clear();
        false
    }

    /// The same pins with every coordinate doubled, so a pin on a half unit is exact (the
    /// coordinates of RUDY). The default is `pins` times 2; a view that knows half units
    /// overrides it.
    fn pins_doubled(&self, net: usize, out: &mut Vec<Point2>) {
        // One scratch list per thread, so the default allocates nothing per net.
        thread_local! {
            static SCRATCH: std::cell::RefCell<Vec<Point>> =
                const { std::cell::RefCell::new(Vec::new()) };
        }
        SCRATCH.with(|s| {
            let mut p = s.borrow_mut();
            self.pins(net, &mut p);
            out.clear();
            out.extend(p.iter().map(|q| [2 * i64::from(q.x), 2 * i64::from(q.y)]));
        });
    }
}

/// Which nets moved since the last update.
///
/// A type of our own; it can become a re-export of the dirty type of the analysis core when
/// that one names placement changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirtySet<'a> {
    /// Every net (global placement moves every cell; a first call; a rebuild).
    All,
    /// These nets, ascending, no duplicates.
    Nets(&'a [u32]),
}

impl DirtySet<'_> {
    /// True when `net` is dirty.
    #[must_use]
    pub fn contains(&self, net: u32) -> bool {
        match self {
            DirtySet::All => true,
            DirtySet::Nets(n) => n.binary_search(&net).is_ok(),
        }
    }
}

/// What a provider keeps per layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerDetail {
    /// One demand per layer and tile.
    PerLayer,
    /// One demand per tile, summed over the layers.
    Summed,
}

/// What an update costs when only some nets moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateKind {
    /// `update(Nets)` equals a fresh build, bit for bit, and costs the dirty nets.
    ExactIncremental,
    /// Any update rebuilds from scratch; the dirty set is ignored.
    Rebuild,
}

/// How much a provider costs, for a consumer to bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CostClass {
    /// Cheap enough to run every iteration of a placement loop.
    InLoop,
    /// Once per step.
    PerStep,
    /// A sign-off run.
    SignOff,
}

/// The static description of a provider.
#[derive(Clone, Copy, Debug)]
pub struct EstimatorMeta {
    /// The provider: `rudy`, `pattern` or `global`.
    pub id: &'static str,
    /// What it keeps per layer.
    pub layers: LayerDetail,
    /// What an update costs.
    pub update: UpdateKind,
    /// How much it costs.
    pub cost: CostClass,
    /// The phase a consumer opens around an update, one of [`ESTIMATE_PHASES`].
    pub phase: &'static str,
}

/// What a consumer needs of a provider.
#[derive(Clone, Copy, Debug)]
pub struct Need {
    /// The detail it reads.
    pub layers: LayerDetail,
    /// The most expensive class it accepts.
    pub max_cost: CostClass,
}

/// True when the provider described by `meta` gives what `need` asks for: a summed need is met
/// by a provider of either detail (the layers are summed), a per-layer need only by a per-layer
/// provider, and the cost is at most the need's. A consumer that is refused raises a code of
/// its own when its step is prepared; there is no silent fallback to a weaker map.
#[must_use]
pub fn admits(meta: &EstimatorMeta, need: &Need) -> bool {
    (meta.layers == need.layers || need.layers == LayerDetail::Summed) && meta.cost <= need.max_cost
}

/// What a demand is counted on, which decides the capacity it is divided by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// Per tile (RUDY): divided by the free track length of the tile.
    Tile,
    /// Per edge into the tile (a router): divided by the free track length of the edge.
    Edge,
}

/// The demand of a provider, read only. Per layer: DBU of wire on the edge into the tile, the
/// convention of the demand map of `sc-route` and of the `map_out` files. Summed: one value per
/// tile.
pub trait DemandView: Sync {
    /// What the provider keeps per layer.
    fn detail(&self) -> LayerDetail;
    /// The layers: 1 when [`LayerDetail::Summed`].
    fn layers(&self) -> usize;
    /// The tiles of every layer.
    fn tiles(&self) -> usize;
    /// What the demand is counted on. The default is the tile.
    fn basis(&self) -> Basis {
        Basis::Tile
    }
    /// The fractional bits of a value: 0 for the demand of a router, the fixed point of RUDY
    /// otherwise.
    fn frac_bits(&self) -> u32;
    /// The demand of `tile` on `layer`.
    fn get(&self, layer: usize, tile: Tile) -> u64;
    /// The demand of every tile of `layer`, in tile order. A provider that stores the values
    /// as they are lends them; one that keeps atomics or another width copies one layer, which
    /// is `8 * tiles` bytes of transient memory. Use this, not `get`, to read many tiles.
    fn slice(&self, layer: usize) -> Cow<'_, [u64]> {
        Cow::Owned(
            (0..self.tiles())
                .map(|t| {
                    #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                    self.get(layer, t as Tile)
                })
                .collect(),
        )
    }
}

/// What an update changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    /// The nets whose final route changed, ascending. `rudy` has no routes and reports every
    /// net that was dirty.
    pub nets: Vec<u32>,
}

/// A congestion map provider.
pub trait CongestionEstimator: Send {
    /// What the provider is.
    fn meta(&self) -> EstimatorMeta;

    /// After the call the state equals a fresh estimate of `view`, at any thread count.
    /// `dirty` names the nets that moved since the last call; a net whose pin count changed is a
    /// dirty net like any other. A provider whose [`UpdateKind`] is `Rebuild` ignores `dirty`,
    /// and the first call routes every net whatever `dirty` says. A view with another net count
    /// than the last call needs [`DirtySet::All`]; an incremental provider refuses `Nets` for it
    /// with a code of its own.
    ///
    /// `job` is the budget and cancel of the step; the charge sink of the analysis core
    /// replaces it where the provider is hosted as an analysis.
    ///
    /// # Errors
    /// The errors of the provider (a pin outside the grid, a demand beyond its range, a spent
    /// budget or a cancel).
    fn update(
        &mut self,
        view: &dyn PlacedView,
        dirty: DirtySet<'_>,
        res: &ResourceModel,
        job: &Job,
    ) -> Result<Changed, Diagnostic>;

    /// The demand after the last update.
    fn demand(&self) -> &dyn DemandView;

    /// A digest of the incremental state: for `pattern`, the first-pass and the current
    /// demand, the ripped set in order and the route records.
    fn state_digest(&self) -> [u8; 32];
}

/// The score used for a tile that is not ranked.
pub const NOT_SCORED: f64 = -1.0;

/// ACE over the tiles of `util` that are scored (`util >= 0`; [`NOT_SCORED`] ones are left
/// out), among those with capacity (`has_capacity`): the mean of the 0.5, 1, 2 and 5 percent
/// highest values. The sort is the stable parallel sort of [`rank_desc`] and the sums are
/// fixed-tree reductions, so the result does not depend on the thread count.
#[must_use]
pub fn ace_of(util: &[f64], has_capacity: &(dyn Fn(usize) -> bool + Sync)) -> [TopShare; 4] {
    let mut ranked: Vec<(f64, usize)> = vec![(0.0, 0); util.len()];
    for_chunks_mut(&mut ranked, GRAIN, |start, chunk| {
        for (k, r) in chunk.iter_mut().enumerate() {
            let t = start + k;
            // A tile that is not scored ranks last.
            *r = (if has_capacity(t) { util[t] } else { NOT_SCORED }, t);
        }
    });
    let live = tree_reduce(
        &ranked,
        GRAIN,
        |c| c.iter().filter(|v| v.0 >= 0.0).count(),
        |a, b| a + b,
    )
    .unwrap_or(0);
    rank_desc(&mut ranked);
    top_shares(&ranked[..live])
}

/// RC, the congestion measure of `RePlAce` (Eq. 14 and 15): the mean of the four shares of
/// ACE, ACE(0.5), ACE(1), ACE(2) and ACE(5), the weights 1 of Eq. 14.
#[must_use]
pub fn rc_of(top: &[TopShare; 4]) -> f64 {
    top.iter().map(|t| t.mean).sum::<f64>() / 4.0
}

/// ACE of the summed use of `d` over `res`, over the tiles `scored` holds. `scale` multiplies
/// the use ([`ResourceModel::use_summed`]).
#[must_use]
pub fn ace(
    res: &ResourceModel,
    d: &dyn DemandView,
    scale: f64,
    scored: &(dyn Fn(Tile) -> bool + Sync),
) -> [TopShare; 4] {
    let n = res.grid().len();
    let mut util = vec![NOT_SCORED; n];
    let layers: Vec<_> = (0..d.layers()).map(|l| d.slice(l)).collect();
    for_chunks_mut(&mut util, GRAIN, |start, chunk| {
        for (k, u) in chunk.iter_mut().enumerate() {
            #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
            let t = (start + k) as Tile;
            if res.length_on(d.basis(), t) > 0 && scored(t) {
                let v: u64 = layers.iter().map(|s| s[start + k]).sum();
                *u = res.use_scaled((d.frac_bits(), d.basis()), v, t, scale);
            }
        }
    });
    ace_of(&util, &|t| {
        #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
        let t = t as Tile;
        res.length_on(d.basis(), t) > 0
    })
}

/// The demand of a provider that has not been updated: no layer, no tile.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoDemand;

impl DemandView for NoDemand {
    fn detail(&self) -> LayerDetail {
        LayerDetail::Summed
    }
    fn layers(&self) -> usize {
        0
    }
    fn tiles(&self) -> usize {
        0
    }
    fn frac_bits(&self) -> u32 {
        0
    }
    fn get(&self, _layer: usize, _tile: Tile) -> u64 {
        0
    }
}

/// The phases of the providers, for a command that lists them as optional phases: a consumer
/// opens the phase of its provider around an update.
pub const ESTIMATE_PHASES: [&str; 3] = [
    "congestion.estimate.rudy",
    "congestion.estimate.pattern",
    "congestion.estimate.global",
];
