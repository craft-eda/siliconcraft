//! Sequence pair annealing of the soft and hard blocks of one level.
//!
//! The state is a sequence pair and a shape per block; [`crate::seqpair::pack`] places the
//! blocks from the lower-left corner of the core. The moves are a swap in the first sequence,
//! a swap in the second, a swap in both and a new shape for one block, with the
//! probabilities of Hier-RTLMP section V. The cost is a weighted sum of terms, each divided by
//! its mean over the first step of moves, as the reference implementation normalises them
//! (`src/mpl/src/SACoreSoftMacro.cpp` of the reference implementation):
//!
//! - area: width times height of the packing;
//! - wirelength: the half-perimeter wirelength of the bundled nets, a soft block at its
//!   centre, a macro at the centre of its place in its tile, an I/O pin where it is;
//! - outline: the width and the height of the packing beyond the core, summed (Adya and
//!   Markov, TVLSI 2003, section III-E), plus the overlap of macro tiles with obstacles over
//!   the longer side of the core;
//! - boundary: for each tile, its macros times its distance from the nearest core edge;
//! - wide (off by default, ours): for each tile, its width times its distance from the bottom
//!   or top edge of the core, the nearer.
//!
//! The first temperature makes the mean cost change of the first step accepted with
//! probability `init_accept`, and the temperature falls geometrically to `min_temp` over
//! `steps` steps of `moves` moves (Hier-RTLMP section V; the formula of the reference
//! implementation). The run keeps the best state that fits the core, or the best state when
//! none fits. A run is serial and reads only its own random stream, so its result does not
//! depend on threads; its arithmetic is integer for the packing and `f64` in a fixed order
//! for the cost.

use craft_kernel::Rng;

use super::cluster::Clusters;
use super::knobs::Settings;
use super::nets::Bundled;
use super::tile::Shape;
use crate::problem::{NONE, Problem};
use crate::seqpair;

/// The fixed data of the annealing runs of one dead space value.
#[derive(Debug)]
pub struct Model<'a> {
    s: &'a Settings,
    net: &'a Bundled,
    /// Soft blocks first, then hard blocks.
    n_soft: usize,
    /// The shapes `(w, h)` of each block.
    shapes: Vec<Vec<(i64, i64)>>,
    /// Hard block `b - n_soft`, shape `k`: twice the centre of each macro from the corner of
    /// the block.
    centre2: Vec<Vec<Vec<[i64; 2]>>>,
    /// Hard block `b - n_soft`, shape `k`: the outer keep-outs.
    keep: Vec<Vec<[i64; 2]>>,
    /// The hard block and the place in its group of each macro.
    slot: Vec<(u32, u32)>,
    /// The macro count of each hard block.
    count: Vec<i64>,
    /// The core size.
    limit: [i64; 2],
    /// The obstacles, from the lower-left corner of the core: x0, y0, x1, y1.
    obstacles: Vec<[i64; 4]>,
}

/// The result of one run.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    /// The first sequence.
    pub pos: Vec<u32>,
    /// The second sequence.
    pub neg: Vec<u32>,
    /// The shape of each block.
    pub shape: Vec<u32>,
    /// The lower-left corner of each block from the lower-left corner of the core.
    pub at: Vec<[i64; 2]>,
    /// True when the packing fits the core and no tile is on an obstacle.
    pub fits: bool,
    /// The cost.
    pub cost: f64,
    /// The width and height beyond the core.
    pub excess: (i64, i64),
}

/// The cost terms of a state, in the order of the weights.
type Terms = [f64; 5];

struct State {
    pos: Vec<u32>,
    neg: Vec<u32>,
    shape: Vec<u32>,
    at: Vec<[i64; 2]>,
    rank: Vec<u32>,
    w: Vec<i64>,
    h: Vec<i64>,
    node2: Vec<[i64; 2]>,
}

/// An undoable move.
#[derive(Clone, Copy)]
enum Move {
    Pos(usize, usize),
    Neg(usize, usize),
    Both(usize, usize, usize, usize),
    Shape(usize, u32),
}

impl<'a> Model<'a> {
    /// The model of one dead space value: `soft_area` per soft block in square DBU, `hard` the
    /// tilings of each group of `cl`.
    #[must_use]
    pub fn new(
        p: &Problem,
        cl: &Clusters,
        hard: &[Vec<Shape>],
        soft_area: &[f64],
        net: &'a Bundled,
        s: &'a Settings,
        limit: [i64; 2],
    ) -> Model<'a> {
        let n_soft = soft_area.len();
        let mut shapes = Vec::with_capacity(n_soft + hard.len());
        for &a in soft_area {
            shapes.push(soft_shapes(a, s.min_ar, s.soft_shapes, limit));
        }
        let mut centre2 = Vec::with_capacity(hard.len());
        let mut keep = Vec::with_capacity(hard.len());
        let mut slot = vec![(NONE, NONE); p.macros.len()];
        let mut count = Vec::with_capacity(hard.len());
        for (g, (shs, (macros, _))) in hard.iter().zip(&cl.groups).enumerate() {
            shapes.push(shs.iter().map(|sh| (sh.w, sh.h)).collect());
            let size = p.masters[p.macros[macros[0] as usize].master as usize].size;
            centre2.push(
                shs.iter()
                    .map(|sh| {
                        sh.corner[0]
                            .iter()
                            .map(|c| [2 * c[0] + i64::from(size.x), 2 * c[1] + i64::from(size.y)])
                            .collect()
                    })
                    .collect(),
            );
            keep.push(shs.iter().map(|sh| sh.keep).collect());
            for (k, &m) in macros.iter().enumerate() {
                slot[m as usize] = (
                    u32::try_from(n_soft + g).unwrap_or(NONE),
                    u32::try_from(k).unwrap_or(NONE),
                );
            }
            count.push(i64::try_from(macros.len()).unwrap_or(i64::MAX));
        }
        let lo = p.outline.lo;
        let obstacles = p
            .obstacles
            .iter()
            .map(|b| {
                [
                    i64::from(b.lo.x) - i64::from(lo.x),
                    i64::from(b.lo.y) - i64::from(lo.y),
                    i64::from(b.hi.x) - i64::from(lo.x),
                    i64::from(b.hi.y) - i64::from(lo.y),
                ]
            })
            .collect();
        Model {
            s,
            net,
            n_soft,
            shapes,
            centre2,
            keep,
            slot,
            count,
            limit,
            obstacles,
        }
    }

    /// The number of blocks.
    #[must_use]
    pub fn blocks(&self) -> usize {
        self.shapes.len()
    }

    /// The soft blocks come first: `0..soft()`.
    #[must_use]
    pub fn soft(&self) -> usize {
        self.n_soft
    }

    /// The shape `(w, h)` of block `b` in shape `k`.
    #[must_use]
    pub fn shape(&self, b: usize, k: u32) -> (i64, i64) {
        self.shapes[b][k as usize]
    }

    fn pack(&self, st: &mut State) -> (i64, i64) {
        for b in 0..self.blocks() {
            let (w, h) = self.shapes[b][st.shape[b] as usize];
            st.w[b] = w;
            st.h[b] = h;
        }
        seqpair::pack(&st.pos, &st.neg, &st.w, &st.h, &mut st.rank, &mut st.at)
    }

    #[allow(clippy::cast_precision_loss, reason = "cost terms are floats")]
    fn terms(&self, st: &mut State) -> (Terms, (i64, i64), bool) {
        let (sw, sh) = self.pack(st);
        let [lw, lh] = self.limit;
        let ex = ((sw - lw).max(0), (sh - lh).max(0));
        // Node positions, doubled.
        let ns = self.n_soft;
        for b in 0..ns {
            st.node2[b] = [2 * st.at[b][0] + st.w[b], 2 * st.at[b][1] + st.h[b]];
        }
        for (m, &(b, k)) in self.slot.iter().enumerate() {
            let hb = b as usize - ns;
            let c = self.centre2[hb][st.shape[b as usize] as usize][k as usize];
            st.node2[ns + m] = [
                2 * st.at[b as usize][0] + c[0],
                2 * st.at[b as usize][1] + c[1],
            ];
        }
        let net = self.net;
        let mut wl = 0.0;
        for n in 0..net.len() {
            let (a, z) = (net.start[n] as usize, net.start[n + 1] as usize);
            let mut lo = [i64::MAX; 2];
            let mut hi = [i64::MIN; 2];
            for &v in &net.nodes[a..z] {
                let q = if (v as usize) < st.node2.len() {
                    st.node2[v as usize]
                } else {
                    net.io[v as usize - st.node2.len()]
                };
                lo = [lo[0].min(q[0]), lo[1].min(q[1])];
                hi = [hi[0].max(q[0]), hi[1].max(q[1])];
            }
            wl += net.weight[n] * ((hi[0] - lo[0]) + (hi[1] - lo[1])) as f64 / 2.0;
        }
        let mut boundary = 0.0;
        let mut wide = 0.0;
        let mut overlap: i64 = 0;
        for hb in 0..self.centre2.len() {
            let b = ns + hb;
            let [kx, ky] = self.keep[hb][st.shape[b] as usize];
            let x0 = st.at[b][0] + kx;
            let y0 = st.at[b][1] + ky;
            let x1 = st.at[b][0] + st.w[b] - kx;
            let y1 = st.at[b][1] + st.h[b] - ky;
            let dy = y0.min(lh - y1).max(0);
            let d = x0.min(lw - x1).max(0).min(dy);
            boundary += (self.count[hb] * d) as f64;
            wide += ((x1 - x0) as f64) * (dy as f64);
            for ob in &self.obstacles {
                let ow = (x1.min(ob[2]) - x0.max(ob[0])).max(0);
                let oh = (y1.min(ob[3]) - y0.max(ob[1])).max(0);
                overlap += ow * oh;
            }
        }
        let outline = (ex.0 + ex.1) as f64 + overlap as f64 / lw.max(lh).max(1) as f64;
        let fits = ex == (0, 0) && overlap == 0;
        (
            [(sw as f64) * (sh as f64), wl, outline, boundary, wide],
            ex,
            fits,
        )
    }

    fn cost(&self, t: &Terms, norm: &Terms) -> f64 {
        let w = &self.s.weights;
        let mut c = 0.0;
        for i in 0..5 {
            if w[i] > 0.0 {
                c += w[i] * t[i] / norm[i];
            }
        }
        c
    }

    fn pick(rng: &mut Rng, n: usize) -> (usize, usize) {
        #[allow(clippy::cast_possible_truncation, reason = "below n, which is a usize")]
        let a = rng.below(n as u64) as usize;
        #[allow(clippy::cast_possible_truncation, reason = "below n - 1")]
        let mut b = rng.below((n - 1) as u64) as usize;
        if b >= a {
            b += 1;
        }
        (a, b)
    }

    fn perturb(&self, st: &mut State, rng: &mut Rng) -> Option<Move> {
        let n = self.blocks();
        let u = rng.next_f64();
        let p = &self.s.moves_p;
        if n >= 2 && u < p[0] + p[1] + p[2] {
            let (a, b) = Self::pick(rng, n);
            if u < p[0] {
                st.pos.swap(a, b);
                return Some(Move::Pos(a, b));
            }
            if u < p[0] + p[1] {
                st.neg.swap(a, b);
                return Some(Move::Neg(a, b));
            }
            // The same two blocks in both sequences.
            let (x, y) = (st.pos[a], st.pos[b]);
            let c = st.neg.iter().position(|&v| v == x)?;
            let d = st.neg.iter().position(|&v| v == y)?;
            st.pos.swap(a, b);
            st.neg.swap(c, d);
            return Some(Move::Both(a, b, c, d));
        }
        #[allow(clippy::cast_possible_truncation, reason = "below n")]
        let b = rng.below(n as u64) as usize;
        let k = self.shapes[b].len();
        if k < 2 {
            return None;
        }
        let old = st.shape[b];
        #[allow(clippy::cast_possible_truncation, reason = "below k - 1")]
        let mut new = rng.below((k - 1) as u64) as u32;
        if new >= old {
            new += 1;
        }
        st.shape[b] = new;
        Some(Move::Shape(b, old))
    }

    fn undo(st: &mut State, m: Move) {
        match m {
            Move::Pos(a, b) => st.pos.swap(a, b),
            Move::Neg(a, b) => st.neg.swap(a, b),
            Move::Both(a, b, c, d) => {
                st.pos.swap(a, b);
                st.neg.swap(c, d);
            }
            Move::Shape(b, old) => st.shape[b] = old,
        }
    }

    /// One annealing run on the random stream `rng`.
    #[must_use]
    pub fn run(&self, rng: &mut Rng) -> Run {
        let n = self.blocks();
        let nodes = self.n_soft + self.slot.len();
        let mut order: Vec<u32> = (0..u32::try_from(n).unwrap_or(0)).collect();
        shuffle(&mut order, rng);
        let pos = order.clone();
        shuffle(&mut order, rng);
        let shape = (0..n)
            .map(|b| {
                let k = self.shapes[b].len();
                #[allow(clippy::cast_possible_truncation, reason = "below k")]
                if b < self.n_soft {
                    (k / 2) as u32
                } else {
                    rng.below(k as u64) as u32
                }
            })
            .collect();
        let mut st = State {
            pos,
            neg: order,
            shape,
            at: vec![[0; 2]; n],
            rank: vec![0; n],
            w: vec![0; n],
            h: vec![0; n],
            node2: vec![[0; 2]; nodes],
        };
        let s = self.s;
        // Normalisation and first temperature from one step of moves, all accepted.
        let mut sums = [0.0; 5];
        let mut seen: Vec<Terms> = Vec::with_capacity(s.moves);
        for _ in 0..s.moves {
            let _ = self.perturb(&mut st, rng);
            let (t, _, _) = self.terms(&mut st);
            for i in 0..5 {
                sums[i] += t[i];
            }
            seen.push(t);
        }
        #[allow(clippy::cast_precision_loss, reason = "a count")]
        let k = seen.len().max(1) as f64;
        let norm: Terms = sums.map(|v| if v / k <= 1e-4 { 1.0 } else { v / k });
        let mut delta = 0.0;
        for i in 1..seen.len() {
            delta += (self.cost(&seen[i], &norm) - self.cost(&seen[i - 1], &norm)).abs();
        }
        #[allow(clippy::cast_precision_loss, reason = "a count")]
        let mut temp = if seen.len() > 1 && delta > 0.0 {
            -(delta / (seen.len() - 1) as f64) / libm::log(s.init_accept)
        } else {
            1.0
        };
        #[allow(clippy::cast_precision_loss, reason = "a count")]
        let factor = libm::exp(libm::log(s.min_temp / temp) / s.steps.max(1) as f64);

        let (t, mut ex, mut fits) = self.terms(&mut st);
        let mut cur = self.cost(&t, &norm);
        let mut best = (
            fits,
            cur,
            st.pos.clone(),
            st.neg.clone(),
            st.shape.clone(),
            ex,
        );
        for _ in 0..s.steps {
            for _ in 0..s.moves {
                let Some(m) = self.perturb(&mut st, rng) else {
                    continue;
                };
                let (t, e, f) = self.terms(&mut st);
                let c = self.cost(&t, &norm);
                let better = (f && !best.0) || (f == best.0 && c < best.1);
                if better {
                    best = (f, c, st.pos.clone(), st.neg.clone(), st.shape.clone(), e);
                }
                if c <= cur || rng.next_f64() < libm::exp(-(c - cur) / temp) {
                    cur = c;
                    ex = e;
                    fits = f;
                } else {
                    Self::undo(&mut st, m);
                }
            }
            temp *= factor;
        }
        let _ = (ex, fits);
        st.pos = best.2;
        st.neg = best.3;
        st.shape = best.4;
        let (t, ex, fits) = self.terms(&mut st);
        Run {
            cost: self.cost(&t, &norm),
            pos: st.pos,
            neg: st.neg,
            shape: st.shape,
            at: st.at,
            fits,
            excess: ex,
        }
    }

    /// The outer keep-outs of hard block `b` in shape `k`.
    #[must_use]
    pub fn keep(&self, b: usize, k: u32) -> [i64; 2] {
        self.keep[b - self.n_soft][k as usize]
    }
}

/// Fisher and Yates.
fn shuffle(v: &mut [u32], rng: &mut Rng) {
    for i in (1..v.len()).rev() {
        #[allow(clippy::cast_possible_truncation, reason = "below i + 1")]
        let j = rng.below((i + 1) as u64) as usize;
        v.swap(i, j);
    }
}

/// The shapes of a soft block of area `a`: `k` aspect ratios (height over width) evenly on a
/// log scale from `min_ar` to `1 / min_ar`, each kept when it fits `limit`, and the squarest
/// that fits otherwise.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "sizes from an area"
)]
pub fn soft_shapes(a: f64, min_ar: f64, k: usize, limit: [i64; 2]) -> Vec<(i64, i64)> {
    let a = a.max(0.0);
    let mut out = Vec::with_capacity(k);
    let lo = libm::log(min_ar);
    for i in 0..k {
        let f = if k == 1 {
            0.5
        } else {
            i as f64 / (k - 1) as f64
        };
        let ar = libm::exp(lo + f * (-2.0 * lo));
        let w = libm::sqrt(a / ar).ceil() as i64;
        let h = if w > 0 {
            (a / w as f64).ceil() as i64
        } else {
            0
        };
        if w <= limit[0] && h <= limit[1] {
            out.push((w, h));
        }
    }
    if out.is_empty() {
        let w = libm::sqrt(a).ceil() as i64;
        out.push((w, w));
    }
    out
}
