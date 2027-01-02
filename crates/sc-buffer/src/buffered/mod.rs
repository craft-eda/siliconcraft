//! The buffered-net model: what a net would cost after an optimal buffering, without building
//! the buffers. Plain data, characterised once from a [`StageModel`](crate::StageModel) and then evaluated per net
//! by table lookups and sums in sink order.
//!
//! - `characterise`: [`Characterised::build`], the tables of every repeater cell and driver
//!   drive class, each number from [`StageModel::stage_detail`](crate::StageModel::stage_detail).
//! - `eval`: [`BufferedModel::net`] on a net: the per-sink rule along its Steiner tree, the gain
//!   depth at each tree node, the buffers and their area per tree edge, the selection.
//! - `ctree`: the cluster-tree variant on the clustering of the stage `buffer` ([`crate::cluster::Cx`]).
//!
//! Sources. The delay of an optimally buffered line is linear in its length \[@otten98, p. 123\];
//! with one ideal buffer (zero intrinsic delay, step input) the spacing is
//! `L_opt = sqrt(2 R_b C_b / (R C))` \[@alpert06, p. 1142, eq. 4\] and the delay per length
//! `R_b C + R C_b + sqrt(2 R_b C_b R C)` \[@alpert06, p. 1141, eq. 1\]. Those closed forms are off
//! once slew and intrinsic delay count \[@li08, p. 72\], so the numbers here are measured on the
//! stage model and the closed forms only check the characterisation on a hand model. The
//! slew-limited spacing is the greedy rule "as far as possible under the slew constraint" of
//! \[@hu07, p. 2016\]; the fixed input slew equal to the slew constraint is that of
//! \[@hu07, p. 2010\] (`timing.buffered_slew = limit`). The per-sink rule decouples every subtree
//! off a sink's path by a buffer of zero input capacitance, so a side branch adds no delay
//! \[@alpert06, p. 1141, assumption 4, and p. 1143, eq. 8\] (`free`). Ours: the steady slew
//! (a repeater's output slew equal to its input slew; Lin et al., DATE 2024, to verify)
//! iterated jointly with the spacing, the short table with `k >= 0` repeaters, the first segment
//! per drive class, the last-stage term, the isolation term (`isolate`), the gain depth per tree
//! node and its downstream capacitance, the cluster tree, the tangent in the driver slew and the
//! selection rule. The gain depth is the ideal tree of `craft_db`'s `ideal_tree_stages`.

mod characterise;
mod ctree;
mod eval;

use craft_core::geom::Point;
use sc_steiner::{SteinerKnobs, Tree};

pub use characterise::{
    Bind, ChainInfo, Characterised, DropWhy, Dropped, GainInfo, MAX_ROUNDS, MAX_SPACINGS, RowInfo,
    STEADY_TOL_PS, STEPS, X_MAX, X_SPACING_MAX,
};
pub use ctree::{Level, MAX_LEVELS};

/// The edge index of an [`BufOut::area_at`] entry that is not on a tree edge: buffers at the
/// driver, or the whole net without a tree (its bounding box).
pub const NET_WIDE: u32 = u32::MAX;

/// A sink of a net as the model reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BufSink {
    /// Where the pin is; `None` without places.
    pub at: Option<Point>,
    /// The input capacitance in fF, by edge at the sink (0 rise, 1 fall).
    pub cap_ff: [f64; 2],
}

/// The wire of a net as the model reads it.
#[derive(Clone, Copy, Debug)]
pub enum BufWire<'a> {
    /// No places: every sink sits at the driver; only the gain depth applies.
    None,
    /// The net's Steiner tree: node 0 the driver, nodes `1..=n` the sinks in input order, then
    /// the Steiner points; edges `(parent, child)` in depth-first preorder.
    Tree(&'a Tree),
    /// The strip bound: the total wire and one path length for every sink, in um.
    Bound {
        /// The total wire length in um.
        total_um: f64,
        /// The path length from the driver to each sink in um.
        path_um: f64,
    },
}

/// One net as the model reads it.
#[derive(Clone, Copy, Debug)]
pub struct BufNetIn<'a> {
    /// The layer group: the index of the unit RC table (0 = signal).
    pub group: u8,
    /// The drive class of the real driver ([`Characterised::drive_class_of`]).
    pub drive: u8,
    /// Where the driver's output pin is.
    pub driver_at: Option<Point>,
    /// The sinks, in the caller's sink order.
    pub sinks: &'a [BufSink],
    /// The wire.
    pub wire: BufWire<'a>,
}

/// The net hop of one sink on one edge: from the real driver's output pin to the sink pin,
/// without the driver's own stage (the timer times the driver at
/// [`BufNetEst::driver_load_ff`]). The delay is `delay0_ps + per_slew * driver_slew`, the
/// tangent at the driver slew of the characterisation. Stored as `f32`; readers widen to `f64`
/// (exact), so the rounding is part of the model.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SinkEst {
    /// The tangent intercept in ps.
    pub delay0_ps: f32,
    /// The slope of the hop in the driver's output slew (ps per ps).
    pub per_slew: f32,
    /// The slew at the sink in ps.
    pub slew_ps: f32,
    /// The slope of the hop in the path length at the sink, in ps per um.
    pub per_um: f32,
}

impl SinkEst {
    /// The hop at the driver's output slew `drv_slew_ps`, widened to `f64`.
    #[must_use]
    pub fn delay_ps(&self, drv_slew_ps: f64) -> f64 {
        f64::from(self.delay0_ps) + f64::from(self.per_slew) * drv_slew_ps
    }
}

/// The caller-owned buffers a net is written into: no allocation per net in the caller's flat
/// table.
#[derive(Debug)]
pub struct BufOut<'o> {
    /// Per edge, per sink in input order; each slice as long as the net's sinks.
    pub sink: [&'o mut [SinkEst]; 2],
    /// The area of the buffers per tree edge, `(edge index, um^2)` in edge order, with
    /// [`NET_WIDE`] last for the buffers at the driver or the whole net without a tree. Cleared
    /// first.
    pub area_at: &'o mut Vec<(u32, f64)>,
}

/// What [`BufferedModel::net`] returns for a selected net, besides what it writes into
/// [`BufOut`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BufNetEst {
    /// The load the real driver sees, by edge at the sinks: the first segment's wire and the
    /// first repeaters' inputs, or the whole net without repeaters.
    pub driver_load_ff: [f64; 2],
    /// The repeaters (counted once per tree edge, so a shared trunk once), the gain-tree
    /// buffers and the decoupling buffers.
    pub buffers: u32,
    /// The area of those buffers in um^2.
    pub area_um2: f64,
}

/// A model of buffered nets.
pub trait BufferedModel: Send + Sync + std::fmt::Debug {
    /// The estimate of `q`, written into `out`; `None` when the net does not take the model
    /// (buffering does not beat the net's own unbuffered path for its drive class, and the
    /// unbuffered net breaks no limit the buffered one meets), and for a net the model cannot
    /// read: no sinks, a sink capacitance that is not finite, `out` slices of another length,
    /// a group or class without a table, or a tree that does not have the driver at node 0, the
    /// sinks next and its edges in preorder. After `None` the contents of `out` are
    /// unspecified.
    fn net(&self, q: &BufNetIn<'_>, out: &mut BufOut<'_>) -> Option<BufNetEst>;
    /// The identity: the model kind, the variant knobs and the bits of every table number.
    fn fingerprint(&self) -> u64;
    /// The drive class of the driver `cell` with output pin `out_pin` at `at`, read through
    /// `m`; `None` when the driver has no delay slope in the load or the group no class. A net
    /// whose driver has no class is not offered to the model.
    ///
    /// # Errors
    /// What the stage model reports.
    fn drive_class_of(
        &self,
        m: &dyn crate::StageModel,
        group: u8,
        cell: craft_core::id::LibCellId,
        out_pin: u16,
        at: Point,
    ) -> Result<Option<u8>, craft_api::diag::Diagnostic>;
    /// The drive class of a source without a drive (a port with no driving cell): the class of
    /// the strongest cell. `None` when the group has no class.
    fn ideal_drive_class(&self, group: u8) -> Option<u8>;
}

/// What the model is made of (`timing.buffered_variant`, proposed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// The repeater chain and the branch rule.
    ChainBranch,
    /// The repeater chain and the gain depth; side branches free.
    ChainGain,
    /// The chain, the branch rule and the gain depth.
    All,
    /// The levels of the stage `buffer`'s clustering, each timed with the chain.
    ClusterTree,
}

/// The cost of a side branch on a sink's path (`timing.buffered_branch`, proposed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Branch {
    /// Decoupled at zero cost \[@alpert06, p. 1141, assumption 4\].
    Free,
    /// One isolation term per side branch on the path (ours).
    Isolate,
}

/// The input slew of a repeater (`timing.buffered_slew`, proposed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlewRule {
    /// The steady slew at the chosen spacing (ours).
    Steady,
    /// The transition limit of the cell \[@hu07, p. 2010\].
    Limit,
}

/// The levels of a gain tree (`timing.buffered_depth`, proposed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// `ceil(log_g H)` levels.
    Ceil,
    /// `log_g H` levels, without the jumps at powers of `g`.
    Continuous,
}

/// The knobs of the characterisation and the evaluation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BufKnobs {
    /// The share of a limit a stage may use (`opt.buffer.limit_share`).
    pub share: f64,
    /// The stage gain of a gain tree, above 1 (`opt.fanout_gain`, 0 there takes `map.gain`).
    pub gain: f64,
    /// Database units per um.
    pub dbu_per_um: f64,
    /// What the model is made of.
    pub variant: Variant,
    /// The side-branch rule.
    pub branch: Branch,
    /// The repeater input slew.
    pub slew: SlewRule,
    /// The gain-tree levels.
    pub depth: Depth,
    /// The tree builder of the cluster tree's levels.
    pub steiner: SteinerKnobs,
    /// The most terminals of a cluster-tree level ordered along a Steiner tree
    /// (`opt.buffer.curve_terms`).
    pub curve_terms: usize,
}

/// The gain-tree levels for a load of `h` times the input capacitance of the root buffer at
/// stage gain `g`: 0 at or below `g`, else `ceil(log_g h)` (`ideal_tree_stages(h, g) + 1`,
/// counting the root) or, continuous, `log_g h`.
#[must_use]
pub fn gain_levels(h: f64, g: f64, depth: Depth) -> f64 {
    if h.is_nan() || h <= g {
        return 0.0;
    }
    match depth {
        Depth::Ceil => f64::from(craft_db::library::ideal_tree_stages(h, g) + 1),
        Depth::Continuous => h.ln() / g.ln(),
    }
}

/// The buffers of an ideal gain tree for a load of `h` root input capacitances at gain `g`:
/// level `j` from the sinks holds `ceil(h / g^j)` buffers, for `j = 1` to the `ceil` levels of
/// [`gain_levels`]; 0 at or below `g`.
#[must_use]
pub fn gain_buffers(h: f64, g: f64) -> u32 {
    let levels = gain_levels(h, g, Depth::Ceil);
    if levels == 0.0 {
        return 0;
    }
    let mut n = 0_u32;
    let mut per = h;
    let mut j = 0.0;
    while j < levels {
        per /= g;
        n = n.saturating_add(ceil_u32(per));
        j += 1.0;
    }
    n
}

/// `x` rounded up to a count, 0 for a value at or below 0 or NaN.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to the u32 range first"
)]
pub(crate) fn ceil_u32(x: f64) -> u32 {
    if x.is_nan() || x <= 0.0 {
        0
    } else {
        x.ceil().min(f64::from(u32::MAX)) as u32
    }
}
