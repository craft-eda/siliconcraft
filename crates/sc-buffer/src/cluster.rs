//! One level of a tree: the order of the terminals along a Steiner tree and the cut of that
//! order into clusters, one stage each.
//!
//! The idea of building a buffer tree bottom up, by grouping sinks that lie close together
//! under a bound on each group, is that of the C-tree of \[@alpert02\]. The cut itself is ours:
//! walk the Steiner tree of the terminals depth first in its defined child order (nearby sinks
//! are then close in the order) and end a cluster where one more terminal would break a limit.
//! The terminals of a cluster are the sinks of one buffer placed at their centroid.
//!
//! A cluster is the longest prefix of the rest of the order whose stage (the largest allowed
//! buffer at the centroid, through `StageModel`) keeps its load, its worst slew and its fanout
//! within `limit_share` times the limits. The prefix is found by a bisection after a cheap bound
//! on the pin loads, so a cluster of `m` terminals costs `O(log m)` estimates. The load and the
//! slew of a prefix are taken to grow with its length, which holds for a growing set of sinks
//! around a moving centroid up to the noise of the wire model.
//!
//! A level of more than `opt.buffer.curve_terms` terminals is ordered along a Hilbert curve
//! \[@hilbert1891\] over the places of its terminals instead of a Steiner tree: the visit order
//! of a space-filling curve keeps points that lie close together close in the order, as the
//! curve heuristic of \[@platzman89\] uses it for a tour, at the cost of one index per terminal
//! and a sort. Equal places keep the terminal order, so the order is a function of the input.
//!
//! A cluster with a timed member (a terminal a required time reaches, [`Term::timed`]) is held
//! to the gain as well; a cluster of untimed terminals only to the limits, since its delay meets
//! no requirement: the largest cluster one stage of the largest buffer carries within them
//! (the design-rule bound of a buffer tree of \[@alpert02\], without the delay objective). With
//! no fanout limit from the library or `max_fanout` such a cluster takes the built-in
//! bound of the trees ([`crate::FANOUT_BACKSTOP`]), which the gain does not replace there.
//! Whether a member is timed only lowers the capacitance bound of a longer prefix, so the load
//! that the bisection tests still grows with the prefix against a bound that can only fall. The
//! fanout bound is tested only by the scan before the bisection, which stops at the first
//! terminal over it; a timed member lifts the built-in bound there, as a timed cluster has never had
//! it (its gain bound holds the load).
//!
//! The arrays of one level are sized by its terminals: the order, one cluster list and one
//! scratch vector of sinks.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use sc_steiner::{Lut, steiner};

use crate::stage::{BufferCell, BuildKnobs, Src, StageModel, StageSink, Term};

/// The centroid of `points`, in integer arithmetic: the sums are exact in 64 bits and the
/// division rounds down. Empty gives the origin.
#[must_use]
pub fn centroid(points: impl IntoIterator<Item = Point>) -> Point {
    let (mut sx, mut sy, mut n) = (0_i64, 0_i64, 0_i64);
    for p in points {
        sx += i64::from(p.x);
        sy += i64::from(p.y);
        n += 1;
    }
    if n == 0 {
        return Point { x: 0, y: 0 };
    }
    // The mean of i32 values is in i32.
    Point {
        x: i32::try_from(sx.div_euclid(n)).unwrap_or(0),
        y: i32::try_from(sy.div_euclid(n)).unwrap_or(0),
    }
}

/// The index of the point `(x, y)` along the Hilbert curve that fills the square of side
/// `2^32` from `(0, 0)` to `(2^32 - 1, 0)` \[@hilbert1891\]: the curve visits the four quadrants
/// in the order lower left, upper left, upper right, lower right, each one the curve of half
/// the side, turned so that it joins its neighbours. Exact in 64 bits.
#[must_use]
pub fn hilbert_index(x: u32, y: u32) -> u64 {
    const N: u64 = 1 << 32;
    let (mut x, mut y) = (u64::from(x), u64::from(y));
    let mut d = 0_u64;
    let mut s = N / 2;
    while s > 0 {
        let rx = u64::from(x & s > 0);
        let ry = u64::from(y & s > 0);
        d += s * s * ((3 * rx) ^ ry);
        if ry == 0 {
            if rx == 1 {
                x = N - 1 - x;
                y = N - 1 - y;
            }
            std::mem::swap(&mut x, &mut y);
        }
        s /= 2;
    }
    d
}

/// The indices of `terms` in the order of their Hilbert index over the box of their places
/// (the lower left corner at the origin), ties in index order.
#[must_use]
pub fn curve_order(terms: &[Term]) -> Vec<usize> {
    let x0 = terms.iter().map(|t| i64::from(t.at.x)).min().unwrap_or(0);
    let y0 = terms.iter().map(|t| i64::from(t.at.y)).min().unwrap_or(0);
    // An i32 minus the smallest i32 of the set lies in 0..2^32.
    let key = |t: &Term| {
        hilbert_index(
            u32::try_from(i64::from(t.at.x) - x0).unwrap_or(u32::MAX),
            u32::try_from(i64::from(t.at.y) - y0).unwrap_or(u32::MAX),
        )
    };
    let mut o: Vec<(u64, usize)> = terms.iter().enumerate().map(|(i, t)| (key(t), i)).collect();
    o.sort_unstable();
    o.into_iter().map(|(_, i)| i).collect()
}

/// The fanout limit `lim` of a stage with no timed sink: `lim`, or [`crate::FANOUT_BACKSTOP`]
/// when it is unbounded, the built-in bound of the trees.
#[must_use]
pub fn untimed_fanout(lim: f64) -> f64 {
    if lim.is_finite() {
        lim
    } else {
        crate::FANOUT_BACKSTOP
    }
}

/// The first limit that a stage breaks, as `(value, limit)`.
#[derive(Clone, Copy, Debug)]
pub enum Over {
    /// The pin capacitance alone, in fF.
    PinCap(f64, f64),
    /// The fanout load.
    Fanout(f64, f64),
    /// The load with the wire, in fF.
    Load(f64, f64),
    /// The worst slew at the output and the sinks, in ps.
    Slew(f64, f64),
}

impl Over {
    /// The value over its limit.
    #[must_use]
    pub fn ratio(&self) -> f64 {
        let (Over::PinCap(v, l) | Over::Fanout(v, l) | Over::Load(v, l) | Over::Slew(v, l)) = *self;
        v / l
    }
}

impl std::fmt::Display for Over {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Over::PinCap(v, l) => write!(f, "the pin load {v} fF is above the limit {l} fF"),
            Over::Fanout(v, l) => write!(f, "the fanout load {v} is above the limit {l}"),
            Over::Load(v, l) => {
                write!(
                    f,
                    "the load with the wire, {v} fF, is above the limit {l} fF"
                )
            }
            Over::Slew(v, l) => write!(f, "the worst slew {v} ps is above the limit {l} ps"),
        }
    }
}

/// What a level reads.
pub struct Cx<'a> {
    /// The stage model.
    pub model: &'a dyn StageModel,
    /// The largest allowed buffer: the cell that sets the size of a cluster.
    pub bmax: &'a BufferCell,
    /// The knobs.
    pub knobs: &'a BuildKnobs,
    /// The FLUTE tables.
    pub lut: &'static Lut,
}

impl Cx<'_> {
    /// The load in fF that one stage of the largest buffer may drive: the share of its
    /// capacitance limit, but not above its input capacitance times the gain. The bound of a
    /// stage with a timed sink, [`Cx::cap_limit_of`] with `true`.
    #[must_use]
    pub fn cap_limit(&self) -> f64 {
        self.cap_limit_of(true)
    }

    /// The load in fF that one stage of the largest buffer may drive: the share of its
    /// capacitance limit, and for a stage with a `timed` sink not above its input capacitance
    /// times the gain. A stage whose sinks have no required time is sized by the limit alone.
    #[must_use]
    pub fn cap_limit_of(&self, timed: bool) -> f64 {
        let lim = self.knobs.share * self.bmax.out_max_cap;
        if timed {
            lim.min(self.bmax.in_cap_ff * self.knobs.gain)
        } else {
            lim
        }
    }

    /// The fanout load that one stage of the largest buffer may drive. The bound of a stage with
    /// a timed sink, [`Cx::fanout_limit_of`] with `true`.
    #[must_use]
    pub fn fanout_limit(&self) -> f64 {
        self.fanout_limit_of(true)
    }

    /// The fanout load that one stage of the largest buffer may drive: the share of the limit of
    /// the buffer and of `max_fanout`; for a stage with no `timed` sink, which the gain does
    /// not bound, the built-in bound of the trees ([`untimed_fanout`]) when neither gives
    /// one.
    #[must_use]
    pub fn fanout_limit_of(&self, timed: bool) -> f64 {
        let lim = self.bmax.out_max_fanout.min(self.knobs.max_fanout);
        self.knobs.share * if timed { lim } else { untimed_fanout(lim) }
    }

    /// The slew in ps that the sinks of a stage may see, given the smallest transition limit of
    /// the sinks.
    #[must_use]
    pub fn trans_limit(&self, min_sink: f64) -> f64 {
        self.knobs.share * self.bmax.out_max_trans.min(min_sink)
    }

    /// The input slew assumed for a stage: the transition limit of the input pin of the buffer
    /// (ours), else of its output pin, else 0.
    #[must_use]
    pub fn in_slew(&self, b: &BufferCell) -> f64 {
        if b.in_max_trans.is_finite() {
            b.in_max_trans
        } else if b.out_max_trans.is_finite() {
            b.out_max_trans
        } else {
            0.0
        }
    }

    /// The band of required time in ps within which a sink counts as critical next to the most
    /// critical one: the delay of the largest buffer at `at` driving half the load of a timed
    /// stage ([`Cx::cap_limit`]) at the input slew `slew`, since a sink behind a cluster buffer
    /// loses about that delay. The rule of the critical-sink isolation (\[@alpert07\]); the
    /// number is ours.
    ///
    /// # Errors
    /// What the stage model reports.
    pub fn isolation_band(&self, at: Point, slew: f64) -> Result<f64, Diagnostic> {
        let big = self.bmax;
        let probe = [StageSink {
            at: big.out_at(at),
            cap_ff: self.cap_limit() / 2.0,
            pin: None,
        }];
        Ok(self
            .model
            .estimate(big.cell, big.out_at(at), &probe, slew)?
            .delay_ps)
    }

    /// The first limit that one stage of the largest buffer breaks for `terms` at their
    /// centroid, `None` when the stage carries them. The tests run in the order pin load,
    /// fanout, load with the wire (which holds the effort bound, [`Cx::cap_limit_of`], when a
    /// terminal is timed), slew \[@sutherland99, @alpert02\]. The one rule of the selection of
    /// the nets that need a tree and of the builder (`Builder::check` with one stage on its input
    /// side).
    ///
    /// # Errors
    /// What the stage model reports.
    pub fn one_stage(&self, terms: &[Term]) -> Result<Option<Over>, Diagnostic> {
        let at = centroid(terms.iter().map(|t| t.at));
        let mut sinks: Vec<StageSink> = Vec::with_capacity(terms.len());
        for t in terms {
            t.sinks_into(&mut sinks);
        }
        self.stage_over(
            terms.iter().map(|t| t.cap_ff).sum(),
            terms.iter().map(|t| t.fanout).sum(),
            &sinks,
            terms
                .iter()
                .map(|t| t.max_trans)
                .fold(f64::INFINITY, f64::min),
            at,
            terms.iter().any(|t| t.timed),
        )
    }

    /// [`Cx::one_stage`] for the pin load `cap`, the fanout load `fanout` and the `sinks` with
    /// the smallest sink transition limit `min_trans`, the stage placed at `entry`; `timed`
    /// when a sink has a required time (the gain bound, [`Cx::cap_limit_of`]).
    ///
    /// # Errors
    /// What the stage model reports.
    pub fn stage_over(
        &self,
        cap: f64,
        fanout: f64,
        sinks: &[StageSink],
        min_trans: f64,
        entry: Point,
        timed: bool,
    ) -> Result<Option<Over>, Diagnostic> {
        let (cap_lim, fo_lim) = (self.cap_limit_of(timed), self.fanout_limit_of(timed));
        if cap > cap_lim {
            return Ok(Some(Over::PinCap(cap, cap_lim)));
        }
        if fanout > fo_lim {
            return Ok(Some(Over::Fanout(fanout, fo_lim)));
        }
        let est = self.model.estimate(
            self.bmax.cell,
            self.bmax.out_at(entry),
            sinks,
            self.in_slew(self.bmax),
        )?;
        if est.load_ff > cap_lim {
            return Ok(Some(Over::Load(est.load_ff, cap_lim)));
        }
        let tr_lim = self.trans_limit(min_trans);
        if est.worst_slew_ps > tr_lim {
            return Ok(Some(Over::Slew(est.worst_slew_ps, tr_lim)));
        }
        Ok(None)
    }

    /// The indices of `terms` in the order of the cut: depth first along the Steiner tree from
    /// `entry`; above `curve_terms` terminals along the Hilbert curve ([`curve_order`]); for the
    /// logical topology, by pin ID (every position is the driver's).
    #[must_use]
    pub fn order(&self, entry: Point, terms: &[Term]) -> Vec<usize> {
        if self.knobs.logical {
            let mut o: Vec<usize> = (0..terms.len()).collect();
            o.sort_by_key(|&i| match terms[i].src {
                Src::Pin(p) => (0, p.raw()),
                Src::Buf(j) => (1, j),
                Src::Outer => (2, 0),
                Src::Port(q) => (3, q.raw()),
            });
            return o;
        }
        if terms.len() > self.knobs.curve_terms {
            return curve_order(terms);
        }
        let mut pins = Vec::with_capacity(terms.len() + 1);
        pins.push((entry, 0_u32));
        for (i, t) in terms.iter().enumerate() {
            pins.push((t.at, u32::try_from(i + 1).unwrap_or(u32::MAX)));
        }
        let tree = steiner(&pins, &self.knobs.steiner, self.lut);
        let mut out = Vec::with_capacity(terms.len());
        for &(_, child) in &tree.edges {
            let c = child as usize;
            if (1..=terms.len()).contains(&c) {
                out.push(c - 1);
            }
        }
        // A terminal that the tree did not list stays in the order, after the others.
        if out.len() != terms.len() {
            let mut seen = vec![false; terms.len()];
            for &i in &out {
                seen[i] = true;
            }
            out.extend((0..terms.len()).filter(|&i| !seen[i]));
        }
        out
    }

    /// Whether `members` fit one stage of the largest buffer at their centroid.
    fn fits(&self, terms: &[Term], members: &[usize]) -> Result<bool, Diagnostic> {
        let at = centroid(members.iter().map(|&i| terms[i].at));
        let mut sinks: Vec<StageSink> = Vec::with_capacity(members.len());
        for &i in members {
            terms[i].sinks_into(&mut sinks);
        }
        let est = self.model.estimate(
            self.bmax.cell,
            self.bmax.out_at(at),
            &sinks,
            self.in_slew(self.bmax),
        )?;
        let min_trans = members
            .iter()
            .map(|&i| terms[i].max_trans)
            .fold(f64::INFINITY, f64::min);
        let timed = members.iter().any(|&i| terms[i].timed);
        Ok(est.load_ff <= self.cap_limit_of(timed)
            && est.worst_slew_ps <= self.trans_limit(min_trans))
    }

    /// Cuts `order` into clusters, in order: lists of indices of `terms`. The capacitance bound of
    /// a prefix is that of its members ([`Cx::cap_limit_of`]): the gain bound from its first
    /// timed member on.
    ///
    /// # Errors
    /// What the stage model reports.
    pub fn cut(&self, terms: &[Term], order: &[usize]) -> Result<Vec<Vec<usize>>, Diagnostic> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < order.len() {
            // The cheap bound: pin capacitance and fanout alone (the wire only adds).
            let (mut cap, mut fo, mut timed) = (0.0, 0.0, false);
            let mut j = i;
            while j < order.len() {
                let t = &terms[order[j]];
                let on = timed || t.timed;
                let (cap_lim, fo_lim) = (self.cap_limit_of(on), self.fanout_limit_of(on));
                if j > i && (cap + t.cap_ff > cap_lim || fo + t.fanout > fo_lim) {
                    break;
                }
                timed |= t.timed;
                cap += t.cap_ff;
                fo += t.fanout;
                j += 1;
            }
            // The longest prefix of order[i..j] that fits, at least one terminal.
            let (mut lo, mut hi) = (1, j - i);
            while lo < hi {
                let mid = lo + (hi - lo).div_ceil(2);
                if self.fits(terms, &order[i..i + mid])? {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            out.push(order[i..i + lo].to_vec());
            i += lo;
        }
        Ok(out)
    }
}
